//! `cargo xtask literals`: lists the interface texts of `app/src` that do not follow the chosen language
//! (`app/src/intl/scan.rs`).
//!
//! Kinds: `a` the en-US catalog has exactly the text, `b` it has it with values or as a part of a longer message, `c`
//! the client's own text. Options: `--kind ab`, `--in ui/settings` (a path prefix), `--count` (a table per area only),
//! `--json FILE` (every find with its place, for scripts).

use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

#[path = "../../app/src/intl/scan.rs"]
pub mod scan;

const USAGE: &str = "usage: cargo xtask literals [--kind abc] [--in PREFIX] [--count] [--json FILE]";

/// The kind of a text as it was drawn; `None` for one without words in plain letters.
pub fn on_screen(text: &str, catalog: &scan::Catalog) -> Option<scan::Kind> {
    if !text.contains(|ch: char| ch.is_ascii_alphabetic()) {
        return None;
    }
    let drawn = format!("fn view() {{ child({text:?}) }}");
    let found = scan::untranslated("", &drawn, &scan::Rules::default(), catalog);
    found.first().map(|found| found.kind)
}

/// The part of the interface a file belongs to: its folder below `ui/`, or the file.
fn area(file: &str) -> &str {
    let rest = file.strip_prefix("ui/").unwrap_or(file);
    match rest.split_once('/') {
        Some((folder, _)) => folder,
        None => rest.trim_end_matches(".rs"),
    }
}

fn table(found: &[scan::Found]) -> String {
    let mut areas: BTreeMap<&str, [usize; 3]> = BTreeMap::new();
    let mut whole = [0; 3];
    for one in found {
        areas.entry(area(&one.file)).or_default()[one.kind as usize] += 1;
        whole[one.kind as usize] += 1;
    }
    let mut out = format!("{:<32}{:>7}{:>7}{:>7}\n", "area", "a", "b", "c");
    for (area, [a, b, c]) in areas.into_iter().chain([("total", whole)]) {
        let _ = writeln!(out, "{area:<32}{a:>7}{b:>7}{c:>7}");
    }
    out
}

pub fn run(repo: &Path, args: &[&str]) -> Result<()> {
    let (mut kinds, mut within, mut count, mut json) = ("abc", "", false, None);
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        match arg {
            "--kind" => kinds = args.next().context(USAGE)?,
            "--in" => within = args.next().context(USAGE)?,
            "--json" => json = Some(args.next().context(USAGE)?),
            "--count" => count = true,
            _ => bail!(USAGE),
        }
    }
    let read = |file: &str| {
        let path = repo.join("tests/intl").join(file);
        fs::read_to_string(&path).with_context(|| path.display().to_string())
    };
    let rules = scan::Rules::read(&read("places.txt")?, &read("allowed.txt")?);
    let catalog = scan::Catalog::read();
    let sources = scan::shown_sources(repo);
    let tests = scan::test_files(&sources);
    let found: Vec<scan::Found> = sources
        .iter()
        .filter(|(file, _)| file.starts_with(within) && !tests.contains(*file))
        .flat_map(|(file, source)| scan::untranslated(file, source, &rules, &catalog))
        .filter(|one| kinds.contains(one.kind.letter()))
        .collect();
    for (file, source) in sources.iter().filter(|(file, _)| file.starts_with(within)) {
        for literal in scan::misplaced(file, source, &rules) {
            println!("! {file}:{} {:?} is looked up where nobody reads it", literal.line, literal.text);
        }
    }
    if let Some(path) = json {
        let rows: Vec<_> = found
            .iter()
            .map(|one| {
                serde_json::json!({
                    "kind": one.kind.letter().to_string(),
                    "file": one.file,
                    "line": one.literal.line,
                    "text": one.literal.text,
                    "template": one.literal.template,
                    "place": one.literal.place.name(),
                    "through": one.literal.through,
                    "function": one.literal.function,
                    "keys": one.keys,
                })
            })
            .collect();
        fs::write(path, serde_json::to_string(&rows)?)?;
    } else if !count {
        for one in &found {
            println!(
                "{} {}:{} [{}] {:?} {}",
                one.kind.letter(),
                one.file,
                one.literal.line,
                one.literal.place.name(),
                one.literal.text,
                one.keys.join(" ")
            );
        }
    }
    print!("{}", table(&found));
    Ok(())
}
