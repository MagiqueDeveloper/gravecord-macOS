//! `cargo xtask overflow`: finds text and controls drawn outside their box, in any interface language.
//!
//! - `overflow run`: opens every scene of `tests/overflow/scenes.txt` in the prebuilt capture app (headless, inert,
//!   answered by a local replay, as `drift capture`) and records it in every language of `--locales`
//!   (`app/src/harness/overflow.rs`). `widest` is a language made of the widest text each message has anywhere; it
//!   stands in for German, so the two do not go in one run. `--drift` adds the scenes of `drift`.
//! - `overflow report [dir]`: reads the records and prints what is outside its box, the same fault of many scenes once,
//!   and what already stands out in `en-US` marked.
//! - `overflow plain [dir]`: reads the records of `marked`, English with full-width letters
//!   (`run --locales en-US,marked`), and prints the texts in plain letters that a message reads: they reached the
//!   screen without the catalog. `--all` adds the rest, which is the client's own texts and what people wrote.
//!
//! Every scene leaves `<out>/<locale>/<scene>.png` and `.overflow.json` (default `target/overflow`, which git
//! ignores). `--setup "<steps>"` runs before the scenes of each launch, for a zoom or another window size.

use crate::{headless, parity, plugins_off, replay};
use anyhow::{Context, Result, bail};
use check::{Element, Frame, Rect, Text};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[path = "../../app/src/harness/overflow_check.rs"]
mod check;

const SCENES: &str = "tests/overflow/scenes.txt";
/// How long an opened scene gets before it is recorded, and a language change before the next record.
const OPENING: u32 = 700;
const LANGUAGE: u32 = 200;
/// The longest script of one launch: a Windows command line ends at 32767 characters.
const SCRIPT: usize = 30_000;
const USAGE: &str = "usage: cargo xtask overflow [run|report|plain] [--out DIR] [--replay DIR] [--locales en-US,widest,...] [--only a,b] [--setup STEPS] [--drift] [--all]";

#[derive(Debug, Default, PartialEq)]
struct Launch {
    name: String,
    setup: String,
    before: String,
    scenes: Vec<Scene>,
}

#[derive(Debug, Default, PartialEq)]
struct Scene {
    name: String,
    steps: String,
    close: Option<String>,
}

/// `name | steps` or `steps`, `[a|b]` in it being one scene per word (`$` in the steps is that word).
fn scenes_of(line: &str) -> Vec<Scene> {
    let (head, words, tail) = match line.split_once('[') {
        Some((head, rest)) => match rest.split_once(']') {
            Some((words, tail)) => (head.trim(), words.split('|').collect(), tail.trim()),
            None => (line, vec![""], ""),
        },
        None => match line.split_once('|') {
            Some((name, steps)) => {
                return vec![Scene {
                    name: name.trim().to_owned(),
                    steps: steps.trim().to_owned(),
                    close: None,
                }];
            }
            None => (line, vec![""], ""),
        },
    };
    let steps = tail.strip_prefix('|').map(str::trim);
    words
        .into_iter()
        .map(|word| Scene {
            name: format!("{head} {word}")
                .trim()
                .replace([' ', '.', '/', ':'], "-"),
            steps: match steps {
                Some(steps) => steps.replace('$', word),
                None => format!("{head} {word}").trim().to_owned(),
            },
            // The settings pages have no such word; `reset` closes them.
            close: (!word.is_empty() && steps.is_none() && !head.ends_with("settings"))
                .then(|| format!("{head} close")),
        })
        .collect()
}

fn launches(text: &str) -> Vec<Launch> {
    let mut launches: Vec<Launch> = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(head) = line.strip_prefix('=') {
            let mut parts = head.split('|').map(|part| part.trim().to_owned());
            launches.push(Launch {
                name: parts.next().unwrap_or_default(),
                setup: parts.next().unwrap_or_default(),
                before: parts.next().unwrap_or_default(),
                scenes: Vec::new(),
            });
        } else if let Some(launch) = launches.last_mut() {
            launch.scenes.extend(scenes_of(line));
        }
    }
    launches
}

/// The lines of `drift`'s manifests, whose own `shot`s become the records.
fn drift_launches(repo: &Path) -> Vec<Launch> {
    [
        "tests/drift/screens.txt",
        "tests/drift/overlay.txt",
        "tests/plugins-off/scenarios.txt",
    ]
    .iter()
    .flat_map(|file| {
        fs::read_to_string(repo.join(file))
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(|line| line.split_once('|'))
            .map(|(name, script)| Launch {
                name: format!("drift-{}", name.trim()),
                setup: script.trim().to_owned(),
                ..Launch::default()
            })
            .collect::<Vec<_>>()
    })
    .collect()
}

/// `shot` in every language, the first of which is on already and is on again afterwards.
fn records(shot: &str, scene: &str, locales: &[&str], out: &Path) -> String {
    let mut steps = String::new();
    for (index, locale) in locales.iter().enumerate() {
        if index > 0 {
            let _ = write!(steps, "locale {locale}; wait {LANGUAGE}; ");
        }
        let path = out.join(locale).join(format!("{scene}.png"));
        let _ = write!(steps, "{shot} {}; ", path.display());
    }
    if locales.len() > 1 {
        let _ = write!(steps, "locale {}; ", locales[0]);
    }
    steps
}

/// The scripts of a launch, none when nothing of it is wanted: its scenes go into as many as `SCRIPT` asks for.
fn scripts(
    launch: &Launch,
    setup: &str,
    locales: &[&str],
    out: &Path,
    only: &[String],
) -> Vec<String> {
    let wanted =
        |name: &str| only.is_empty() || only.iter().any(|part| name.contains(part.as_str()));
    let mut steps = format!("{}; locale {}; ", parity::SESSION_CHECK, locales[0]);
    let mut count = 0;
    if launch.scenes.is_empty() {
        if !wanted(&launch.name) {
            return Vec::new();
        }
        for (index, step) in launch.setup.split(';').map(str::trim).enumerate() {
            let shot = ["shot @", "overlay shot @"]
                .iter()
                .find_map(|verb| Some((verb.trim_end_matches(" @"), step.strip_prefix(verb)?)));
            match shot {
                Some((verb, name)) => {
                    count += 1;
                    let name = format!("{}-{}", launch.name, name.replace('/', "-"));
                    steps.push_str(&records(verb, &name, locales, out));
                }
                None => {
                    let _ = write!(steps, "{step}; ");
                }
            }
            if index == 0 && !setup.is_empty() {
                let _ = write!(steps, "{setup}; ");
            }
        }
        if count == 0 {
            steps.push_str("wait 800; ");
            steps.push_str(&records("shot", &launch.name, locales, out));
        }
        return vec![steps];
    }
    let _ = write!(steps, "{}; {setup}; ", launch.setup);
    let shot = if launch.name.starts_with("overlay") {
        "overlay shot"
    } else {
        "shot"
    };
    let start = steps;
    let mut all: Vec<String> = Vec::new();
    for scene in &launch.scenes {
        if !wanted(&scene.name) && !wanted(&launch.name) {
            continue;
        }
        let mut steps = String::new();
        let _ = write!(
            steps,
            "{}; {}; wait {OPENING}; ",
            launch.before, scene.steps
        );
        steps.push_str(&records(shot, &scene.name, locales, out));
        if let Some(close) = &scene.close {
            let _ = write!(steps, "{close}; ");
        }
        let _ = write!(steps, "key escape; reset; ");
        match all.last_mut() {
            Some(last) if last.len() + steps.len() <= SCRIPT => last.push_str(&steps),
            _ => all.push(format!("{start}{steps}")),
        }
    }
    all
}

pub fn run(repo: &Path, args: &[&str]) -> Result<()> {
    let mut out = repo.join("target").join("overflow");
    let mut recording = None;
    let mut locales = vec!["en-US", "widest"];
    let mut only: Vec<String> = Vec::new();
    let mut setup = "";
    let (mut drift, mut all) = (false, false);
    let (mode, rest) = match args {
        [mode @ ("run" | "report" | "plain"), rest @ ..] => (*mode, rest),
        rest => ("all", rest),
    };
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        let mut value = || rest.next().copied().context("flag without a value");
        match *arg {
            "--out" => out = PathBuf::from(value()?),
            "--replay" => recording = Some(PathBuf::from(value()?)),
            "--locales" => locales = value()?.split(',').collect(),
            "--only" => only.extend(value()?.split(',').map(str::to_owned)),
            "--setup" => setup = value()?,
            "--drift" => drift = true,
            "--all" => all = true,
            flag if flag.starts_with("--") => bail!(USAGE),
            dir => out = PathBuf::from(dir),
        }
    }
    if locales.contains(&"widest") && locales.contains(&"de") {
        bail!("widest stands in for de: record them in two runs");
    }
    if mode == "plain" {
        let text = plain(&out.join("marked"), all)?;
        fs::write(out.join("plain.txt"), &text)?;
        println!("{text}");
        return Ok(());
    }
    if locales.contains(&"marked") && (locales.contains(&"widest") || locales.contains(&"de")) {
        bail!("marked stands in for de too: record it in a run of its own");
    }
    if mode != "report" {
        let mut wanted = launches(&fs::read_to_string(repo.join(SCENES)).context(SCENES)?);
        if drift {
            wanted.extend(drift_launches(repo));
        }
        for locale in &locales {
            fs::create_dir_all(out.join(locale))?;
        }
        let out = fs::canonicalize(&out)?;
        let out = PathBuf::from(out.display().to_string().trim_start_matches(r"\\?\"));
        let scripts: Vec<(String, String)> = wanted
            .iter()
            .flat_map(|launch| {
                scripts(launch, setup, &locales, &out, &only)
                    .into_iter()
                    .enumerate()
                    .map(|(index, script)| (format!("{}-{}", launch.name, index + 1), script))
            })
            .collect();
        capture(repo, &scripts, recording, &out)?;
    }
    if mode != "run" {
        let text = report(&out, all)?;
        fs::write(out.join("report.txt"), &text)?;
        println!("{text}");
    }
    Ok(())
}

fn capture(
    repo: &Path,
    scripts: &[(String, String)],
    recording: Option<PathBuf>,
    out: &Path,
) -> Result<()> {
    let recording = recording
        .or_else(crate::drift::default_replay)
        .context("no recording: pass --replay <folder> (a `GRAVECORD_RECORD` recording)")?;
    let built = parity::target_dir(repo).join("debug").join("gravecord.exe");
    if !built.exists() {
        bail!(
            "{} is missing: build it first with `cargo build -p gravecord --features capture`",
            built.display()
        );
    }
    let exe = parity::run_copy(&built)?;
    let runs = out.join("runs");
    fs::create_dir_all(&runs)?;
    // The child inherits this process's environment.
    // SAFETY: xtask is single-threaded here; the replay servers' threads never read the environment.
    unsafe {
        for key in [
            "GRAVECORD_INERT",
            "GRAVECORD_NO_SETTINGS_WRITE",
            "GRAVECORD_OVERFLOW",
        ] {
            std::env::set_var(key, "1");
        }
    }
    for (index, (name, script)) in scripts.iter().enumerate() {
        let options = replay::Options {
            ready_delay_ms: None,
            no_latency: false,
            log: Some(runs.join(format!("{name}.replay.log"))),
        };
        let server = replay::start(&recording, 0, options)?;
        // SAFETY: as above.
        unsafe {
            std::env::set_var("GRAVECORD_REPLAY", &server.url);
            std::env::set_var(
                "GRAVECORD_REPLAY_ACCOUNT",
                server.account.as_deref().unwrap_or("0"),
            );
        }
        fs::write(runs.join(format!("{name}.script")), script)?;
        let last = runs.join(format!("{name}.png"));
        let _ = fs::remove_file(&last);
        let args = [
            "--capture".to_owned(),
            last.display().to_string(),
            "300".to_owned(),
            "--script".to_owned(),
            script.clone(),
        ];
        let started = Instant::now();
        print!("[{}/{}] {name} ... ", index + 1, scripts.len());
        let pid = headless::spawn(&exe, &args, repo)?;
        // A step takes a tenth of a second, a wait what it says; a debug build draws slowly.
        let steps = script.matches(';').count() as u64;
        let limit = Duration::from_secs(180) + Duration::from_millis(steps * 900);
        let mut killed = false;
        while plugins_off::running(pid) {
            if started.elapsed() > limit {
                let _ = std::process::Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/F"])
                    .output();
                killed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        let state = if killed {
            "timed out"
        } else if last.exists() {
            "done"
        } else {
            "ended early"
        };
        println!("{state} after {:.0?}", started.elapsed());
    }
    let _ = fs::remove_file(&exe);
    Ok(())
}

/// Everything known of one fault: the same code past the same box.
#[derive(Default)]
struct Fault {
    worst: Option<(f32, String)>,
    locales: BTreeSet<String>,
    scenes: BTreeSet<String>,
}

fn report(out: &Path, all: bool) -> Result<String> {
    let mut faults: BTreeMap<(String, String, String), Fault> = BTreeMap::new();
    let mut english: BTreeMap<(String, String, String), f32> = BTreeMap::new();
    let mut frames = 0;
    for dir in fs::read_dir(out)?.flatten().map(|entry| entry.path()) {
        if !dir.is_dir() || dir.ends_with("runs") {
            continue;
        }
        let mut files: Vec<PathBuf> = fs::read_dir(&dir)?
            .flatten()
            .map(|entry| entry.path())
            .collect();
        files.sort();
        for file in files {
            let Some(scene) = file
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".overflow.json"))
            else {
                continue;
            };
            let value: Value = serde_json::from_str(&fs::read_to_string(&file)?)
                .with_context(|| file.display().to_string())?;
            let frame =
                read_frame(&value).with_context(|| format!("{}: not a record", file.display()))?;
            let locale = value["locale"].as_str().unwrap_or("?").to_owned();
            frames += 1;
            for finding in frame.check() {
                let key = key_of(&finding);
                if locale == "en-US" {
                    let known = english.entry(key.clone()).or_default();
                    *known = known.max(finding.px);
                }
                let fault = faults.entry(key).or_default();
                if fault.worst.as_ref().is_none_or(|(px, _)| finding.px > *px) {
                    fault.worst =
                        Some((finding.px, format!("{}\t{locale}\t{scene}", finding.line())));
                }
                fault.locales.insert(locale.clone());
                fault.scenes.insert(scene.to_owned());
            }
        }
    }
    let mut lines: Vec<(bool, String, f32, String)> = Vec::new();
    for (key, fault) in faults {
        let Some((px, line)) = fault.worst else {
            continue;
        };
        // In English it is as it was made, unless another language passes the box further.
        let made_so = english.get(&key).is_some_and(|known| px <= known + 1.);
        if (made_so || key.0 == "short") && !all {
            continue;
        }
        let more = format!(
            "\t{} scenes\t{}",
            fault.scenes.len(),
            fault.locales.into_iter().collect::<Vec<_>>().join(",")
        );
        lines.push((made_so, key.0, px, line + &more));
    }
    lines.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)).then(b.2.total_cmp(&a.2)));
    let mut text = format!("{frames} records, {} faults\n", lines.len());
    for (made_so, _, _, line) in lines {
        let _ = writeln!(text, "{}{line}", if made_so { "en-US\t" } else { "" });
    }
    Ok(text)
}

/// The texts of the records in `dir` with words in plain letters: `kind text  source  scenes`.
fn plain(dir: &Path, all: bool) -> Result<String> {
    let catalog = crate::literals::scan::Catalog::read();
    let mut texts: BTreeMap<(char, String, String), BTreeSet<String>> = BTreeMap::new();
    let mut frames = 0;
    for file in fs::read_dir(dir).with_context(|| dir.display().to_string())?.flatten().map(|entry| entry.path()) {
        let Some(scene) = file.file_name().and_then(|name| name.to_str()?.strip_suffix(".overflow.json")) else {
            continue;
        };
        let value: Value = serde_json::from_str(&fs::read_to_string(&file)?).with_context(|| file.display().to_string())?;
        let frame = read_frame(&value).with_context(|| format!("{}: not a record", file.display()))?;
        frames += 1;
        for text in &frame.texts {
            let whole = text.whole.as_deref().unwrap_or(&text.text);
            if let Some(kind) = crate::literals::on_screen(whole, &catalog)
                && (all || kind != crate::literals::scan::Kind::Own)
            {
                texts
                    .entry((kind.letter(), whole.to_owned(), source_of(&frame, text)))
                    .or_default()
                    .insert(scene.to_owned());
            }
        }
    }
    let mut out = format!("{frames} records, {} plain texts\n", texts.len());
    for ((kind, text, source), scenes) in texts {
        let first = scenes.first().map_or("", String::as_str);
        let _ = writeln!(out, "{kind}\t{text:?}\t{source}\t{} scenes\t{first}", scenes.len());
    }
    Ok(out)
}

/// Where the nearest box around `text` that knows it was written.
fn source_of(frame: &Frame, text: &Text) -> String {
    let mut parent = text.parent;
    while let Some(element) = parent.and_then(|index| frame.boxes.get(index)) {
        if !element.source.is_empty() {
            return element.source.clone();
        }
        parent = element.parent;
    }
    String::new()
}

/// The same fault in another language or scene has the same key.
fn key_of(finding: &check::Finding) -> (String, String, String) {
    (
        finding.kind.to_owned(),
        finding.source.first().cloned().unwrap_or_default(),
        finding.outer.clone(),
    )
}

/// A record of `app/src/harness/overflow.rs`.
fn read_frame(value: &Value) -> Option<Frame> {
    let number = |value: &Value| value.as_f64().map(|n| n as f32);
    let rect = |value: &Value| {
        Some(Rect {
            x: number(value.get(0)?)?,
            y: number(value.get(1)?)?,
            w: number(value.get(2)?)?,
            h: number(value.get(3)?)?,
        })
    };
    let index = |value: &Value| value.as_u64().map(|n| n as usize);
    Some(Frame {
        window: (
            number(value["window"].get(0)?)?,
            number(value["window"].get(1)?)?,
        ),
        boxes: value["boxes"]
            .as_array()?
            .iter()
            .map(|b| {
                let inset = rect(b.get(2)?)?;
                let flags = b.get(3)?.as_u64()?;
                let on = |bit: u32| flags >> bit & 1 == 1;
                Some(Element {
                    parent: index(b.get(0)?),
                    rect: rect(b.get(1)?)?,
                    inset: [inset.x, inset.y, inset.w, inset.h],
                    painted: on(0),
                    clip: (on(1), on(2)),
                    scroll: (on(3), on(4)),
                    fixed: (on(5), on(6)),
                    absolute: on(7),
                    picture: on(8),
                    source: b.get(4)?.as_str()?.to_owned(),
                })
            })
            .collect::<Option<_>>()?,
        texts: value["texts"]
            .as_array()?
            .iter()
            .map(|t| {
                Some(Text {
                    parent: index(t.get(0)?),
                    rows: t
                        .get(1)?
                        .as_array()?
                        .iter()
                        .map(rect)
                        .collect::<Option<_>>()?,
                    text: t.get(2)?.as_str()?.to_owned(),
                    whole: t.get(3)?.as_str().map(str::to_owned),
                })
            })
            .collect::<Option<_>>()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_with_words_is_one_scene_each() {
        let scenes = scenes_of("boost-cancel [confirm|error]");
        assert_eq!(scenes[1].name, "boost-cancel-error");
        assert_eq!(scenes[1].steps, "boost-cancel error");
        assert_eq!(scenes[1].close.as_deref(), Some("boost-cancel close"));
        let scenes = scenes_of("poll [radio|closed] | poll demo $");
        assert_eq!(
            (scenes[0].name.as_str(), scenes[0].steps.as_str()),
            ("poll-radio", "poll demo radio")
        );
        assert_eq!(scenes[0].close, None);
        let scenes = scenes_of("members | click 1000 57");
        assert_eq!(
            (scenes[0].name.as_str(), scenes[0].steps.as_str()),
            ("members", "click 1000 57")
        );
    }

    #[test]
    fn a_scene_is_recorded_in_every_language_and_left_in_the_first() {
        let launches =
            launches("= shop | window size 1280 720 | premium none\norb-wallet [error]\n");
        let out = Path::new("out");
        let [script] = scripts(&launches[0], "", &["en-US", "tr"], out, &[])
            .try_into()
            .expect("one script");
        let first = script.find("en-US").expect("English first");
        assert!(first < script.find("locale tr").expect("then Turkish"));
        assert!(script.contains("premium none; orb-wallet error; wait"));
        assert!(script.ends_with("locale en-US; orb-wallet close; key escape; reset; "));
        assert!(scripts(&launches[0], "", &["tr"], out, &["nitro".to_owned()]).is_empty());
    }

    #[test]
    fn a_long_list_goes_into_several_launches_that_each_fit_a_command_line() {
        let words: Vec<String> = (0..300).map(|index| format!("word{index}")).collect();
        let text = format!("= long | premium 2 | reset\nstep [{}]\n", words.join("|"));
        let all = scripts(
            &launches(&text)[0],
            "",
            &["en-US", "tr"],
            Path::new("out"),
            &[],
        );
        assert!(all.len() > 1);
        for script in &all {
            assert!(script.len() < 32_000 && script.contains("; premium 2; "));
        }
        for word in &words {
            let step = format!("; step {word}; ");
            assert_eq!(
                all.iter().filter(|script| script.contains(&step)).count(),
                1
            );
        }
    }

    #[test]
    fn the_scene_list_is_readable() {
        let text = include_str!("../../tests/overflow/scenes.txt");
        let launches = launches(text);
        let mut names = BTreeSet::new();
        for launch in &launches {
            assert!(!launch.scenes.is_empty(), "{}", launch.name);
            for scene in &launch.scenes {
                assert!(names.insert(scene.name.clone()), "{} twice", scene.name);
                assert!(!scene.steps.contains(['[', ']', '$']), "{}", scene.steps);
            }
        }
        assert!(names.len() > 600, "{}", names.len());
    }

    /// Only what a message reads is listed without `--all`; full-width letters came from the catalog.
    #[test]
    fn plain_letters_on_a_marked_screen_are_listed() {
        let dir = std::env::temp_dir().join(format!("gravecord-plain-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("a folder");
        let text = |text: &str| serde_json::json!([1, [[2., 3., 9., 5.]], text, null]);
        let record = serde_json::json!({
            "boxes": [
                [null, [1., 2., 30., 40.], [0., 0., 0., 0.], 1, "a.rs:1"],
                [0, [2., 3., 4., 5.], [0., 0., 0., 0.], 0, ""],
            ],
            "texts": [text("User Settings"), text("\u{ff33}\u{ff41}\u{ff56}\u{ff45}"), text("Words of a person"), text("12:30")],
            "window": [100., 70.],
        });
        fs::write(dir.join("page.overflow.json"), record.to_string()).expect("a record");
        let listed = |all| plain(&dir, all).expect("a list").lines().skip(1).map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(listed(false), ["a\t\"User Settings\"\ta.rs:1\t1 scenes\tpage"]);
        assert_eq!(listed(true).len(), 2);
        fs::remove_dir_all(&dir).expect("the folder goes");
    }

    /// `a_record_is_written_as_the_report_reads_it` of the app writes the same text.
    #[test]
    fn a_record_is_read_back() {
        let written: Value = serde_json::from_str(
            r#"{"boxes":[[null,[1.0,2.0,30.0,40.0],[8.0,7.0,6.0,5.0],69,"a.rs:1"],[0,[2.0,3.0,4.0,5.0],[0.0,0.0,0.0,0.0],256,""]],"texts":[[1,[[2.0,3.0,9.0,5.0]],"Kam\u2026","Kamera"]],"window":[100.0,70.0]}"#,
        )
        .expect("a record");
        let frame = read_frame(&written).expect("a frame");
        assert_eq!(frame.window, (100., 70.));
        let [outer, inner] = frame.boxes.as_slice() else {
            panic!("two boxes");
        };
        assert_eq!(outer.rect.right(), 31.);
        assert_eq!(outer.inset, [8., 7., 6., 5.]);
        assert!(outer.painted && outer.clip == (false, true) && outer.fixed == (false, true));
        assert!(!outer.picture && !outer.absolute && outer.source == "a.rs:1");
        assert!(inner.parent == Some(0) && inner.picture && !inner.painted);
        assert_eq!(frame.texts[0].text, "Kam\u{2026}");
        assert_eq!(frame.texts[0].whole.as_deref(), Some("Kamera"));
        assert_eq!(frame.texts[0].rows[0].w, 9.);
    }
}
