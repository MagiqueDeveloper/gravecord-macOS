//! The interface language at run time: which locale shows, and fetching its catalog.
//!
//! `LocaleStore` (module 773669) takes the locale from the settings proto's `localization.locale` (READY, the cached
//! proto, `USER_SETTINGS_PROTO_UPDATE`), and before any of those from the system language matched to the available
//! locales (module 792996 `initialLocale`, module 226536 `kt`). `setLocale` (module 449275) then loads the locale's
//! catalog chunk and everything re-renders in it, without a restart. Here the chunk is the pinned build's own asset,
//! fetched once from the asset host like the fonts and kept on disk (`intl/<asset>.json`); en-US is compiled in.
//!
//! The account's choice is also kept in `storage.json` (`intl.locale`), standing in for the official client's cached
//! settings proto, so the next start shows the language before READY.

use gpui::App;
use std::sync::{Mutex, OnceLock};

#[cfg(test)]
mod scan;

const STORAGE_KEY: &str = "intl.locale";

/// The locale shown until the account's arrives: last run's choice, else the system language.
pub fn startup_locale() -> &'static str {
    static STARTUP: OnceLock<&'static str> = OnceLock::new();
    STARTUP.get_or_init(|| {
        let locales = dc_proto::settings::LOCALES;
        if let Some(saved) = crate::storage::get(STORAGE_KEY)
            && let Some(found) = saved
                .as_str()
                .and_then(|code| locales.iter().copied().find(|known| *known == code))
        {
            return found;
        }
        let system = sys_locale::get_locale().unwrap_or_default();
        dc_intl::match_locale(&system, locales, dc_intl::DEFAULT_LOCALE)
    })
}

/// `initialLocale` (module 792996): the locale the client started in. Unit tests start in en-US and read no storage.
pub fn initial_locale() -> &'static str {
    if cfg!(test) {
        dc_intl::DEFAULT_LOCALE
    } else {
        startup_locale()
    }
}

/// Keeps the account's locale for the next start.
pub fn remember(code: &'static str) {
    static LAST: Mutex<Option<&'static str>> = Mutex::new(None);
    let Ok(mut last) = LAST.lock() else {
        return;
    };
    if *last == Some(code) {
        return;
    }
    *last = Some(code);
    if crate::storage::get(STORAGE_KEY)
        .as_ref()
        .and_then(|value| value.as_str())
        != Some(code)
    {
        crate::storage::set(STORAGE_KEY, serde_json::Value::from(code));
    }
}

/// `--font-primary` after "gg sans", per locale (`952007.*.css`: `:root` and the `:root:lang(...)` overrides). The
/// generic `sans-serif` is left out; what no family covers goes to the system fallback, as in Chromium.
fn primary_stack(code: &str) -> &'static [&'static str] {
    const DEFAULT: &[&str] = &["Noto Sans", "Helvetica Neue", "Helvetica", "Arial"];
    match code {
        "ko" => &[
            "Apple SD Gothic Neo",
            "NanumBarunGothic",
            "맑은 고딕",
            "Malgun Gothic",
            "Gulim",
            "굴림",
            "Dotum",
            "돋움",
            "Noto Sans",
            "Helvetica Neue",
            "Helvetica",
            "Arial",
        ],
        "ja" => &[
            "Hiragino Sans",
            "ヒラギノ角ゴ ProN W3",
            "Hiragino Kaku Gothic ProN",
            "メイリオ",
            "Meiryo",
            "Osaka",
            "MS PGothic",
            "Noto Sans",
            "Helvetica Neue",
            "Helvetica",
            "Arial",
        ],
        "zh-CN" => &[
            "Microsoft YaHei New",
            "微软雅黑",
            "Microsoft Yahei",
            "Microsoft JhengHei",
            "宋体",
            "SimSun",
            "Noto Sans",
            "Helvetica Neue",
            "Helvetica",
            "Arial",
        ],
        "zh-TW" => &[
            "Microsoft JhengHei",
            "微軟正黑體",
            "Microsoft JhengHei UI",
            "Microsoft YaHei",
            "微軟雅黑",
            "宋体",
            "SimSun",
            "Noto Sans",
            "Helvetica Neue",
            "Helvetica",
            "Arial",
        ],
        // bg, el, ru and uk repeat the default stack.
        _ => DEFAULT,
    }
}

/// The fallback families of the interface font in the current locale, for the root text style.
pub fn font_fallbacks() -> gpui::FontFallbacks {
    static MADE: Mutex<Option<(&'static str, gpui::FontFallbacks)>> = Mutex::new(None);
    let code = dc_intl::locale();
    let Ok(mut made) = MADE.lock() else {
        return gpui::FontFallbacks::default();
    };
    match &*made {
        Some((known, fallbacks)) if *known == code => fallbacks.clone(),
        _ => {
            let fallbacks = gpui::FontFallbacks::from_fonts(
                primary_stack(code)
                    .iter()
                    .map(|family| (*family).to_owned())
                    .collect(),
            );
            *made = Some((code, fallbacks.clone()));
            fallbacks
        }
    }
}

/// The error of the last catalog load that failed (module 449275's `error`), cleared when a load starts or succeeds.
fn failed() -> &'static Mutex<Option<String>> {
    static FAILED: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    FAILED.get_or_init(Mutex::default)
}

/// Why the interface catalog could not be loaded, while that is so: module 638421 then shows "An error occurred
/// loading {locale}" with this message in place of the app.
pub fn load_error() -> Option<String> {
    failed().lock().ok().and_then(|failed| failed.clone())
}

fn set_load_error(error: Option<String>) {
    if let Ok(mut failed) = failed().lock() {
        *failed = error;
    }
}

type Load = std::thread::JoinHandle<Result<(), String>>;

/// The load `preload` started, until `apply` asks for its locale.
static PRELOAD: Mutex<Option<(&'static str, Load)>> = Mutex::new(None);

/// The language of the texts that are compiled in, for a window shown before anything is loaded.
pub fn speak() {
    dc_intl::set_locale(startup_locale());
}

/// Starts reading the catalog the window opens in, so that its first frame shows it and not en-US. Only from the disk
/// cache: what is not there yet is left to `apply`.
pub fn preload() {
    let code = startup_locale();
    // The update splash opens before any view asks for the locale, and its texts are compiled in.
    speak();
    if dc_intl::is_loaded(code) {
        return;
    }
    let load = std::thread::Builder::new()
        .name("intl-read".to_owned())
        .spawn(move || {
            let result = load_from(code, cache_path, |missing| {
                if missing.is_empty() {
                    Ok(Vec::new())
                } else {
                    Err("not on disk yet".to_owned())
                }
            });
            crate::start_trace::mark("locale_loaded");
            result
        });
    if let (Ok(load), Ok(mut preload)) = (load, PRELOAD.lock()) {
        *preload = Some((code, load));
    }
}

fn loading() -> &'static Mutex<Vec<&'static str>> {
    static LOADING: OnceLock<Mutex<Vec<&'static str>>> = OnceLock::new();
    LOADING.get_or_init(Mutex::default)
}

/// Shows `code` from now on, loading its catalog first if it is not here yet (the frames in between show en-US, as
/// the official loader's fallback does). Called every frame; cheap when nothing changed.
pub fn apply(code: &'static str, cx: &mut App) {
    dc_http::set_locale(code);
    if dc_intl::set_locale(code) {
        tracing::info!(locale = code, "interface locale");
        cx.refresh_windows();
    }
    if dc_intl::is_loaded(code) {
        return;
    }
    {
        let Ok(mut loading) = loading().lock() else {
            return;
        };
        if loading.contains(&code) {
            return;
        }
        loading.push(code);
    }
    set_load_error(None);
    let started = PRELOAD.lock().ok().and_then(|mut preload| preload.take());
    let (loaded, result) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let ready = started
            .filter(|(started, _)| *started == code)
            .and_then(|(_, load)| load.join().ok())
            .is_some_and(|result| result.is_ok());
        let _ = loaded.send(if ready { Ok(()) } else { load(code) });
    });
    cx.spawn(async move |cx| {
        let result = result
            .await
            .unwrap_or_else(|_| Err("the loader stopped".to_owned()));
        match result {
            Ok(()) => tracing::info!(locale = code, "interface catalog ready"),
            // Module 638421's error page; the next change of locale tries again.
            Err(error) => {
                tracing::warn!(locale = code, %error, "interface catalog unavailable");
                set_load_error(Some(error));
            }
        }
        if let Ok(mut loading) = loading().lock() {
            loading.retain(|known| *known != code);
        }
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
}

/// The harness's `locale` step: the catalog loaded on this thread before the step's next frame.
#[cfg(feature = "capture")]
pub fn load_now(code: &str) -> String {
    if dc_intl::is_loaded(code) {
        return "catalog ready".to_owned();
    }
    match load(code) {
        Ok(()) => "catalog loaded".to_owned(),
        Err(error) => format!("catalog unavailable: {error}"),
    }
}

fn cache_path(file: &str) -> Option<std::path::PathBuf> {
    let dir = crate::storage::data_dir()?.join("intl");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join(file).with_extension("json"))
}

/// The catalogs of `code` installed, one per loader: each from the disk cache, else from the pinned build's chunk on
/// the asset host (fetched together). A catalog that cannot be had leaves its messages in en-US.
fn load(code: &str) -> Result<(), String> {
    load_from(code, cache_path, fetch_all)
}

/// [`load`] with its disk cache and its fetch given, so a test can stand in for both.
fn load_from(
    code: &str,
    cache_path: impl Fn(&str) -> Option<std::path::PathBuf>,
    fetch_all: impl FnOnce(&[&'static str]) -> Result<Vec<Fetched>, String>,
) -> Result<(), String> {
    dc_intl::install(
        code,
        &catalogs_from(code, cache_path, fetch_all)?
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
    )
}

/// The catalogs of `code` as [`load`] installs them, for the harness's `locale widest`.
#[cfg(feature = "capture")]
pub(crate) fn catalogs(code: &str) -> Result<Vec<String>, String> {
    catalogs_from(code, cache_path, fetch_all)
}

/// The catalogs' JSON, module 802249's first.
fn catalogs_from(
    code: &str,
    cache_path: impl Fn(&str) -> Option<std::path::PathBuf>,
    fetch_all: impl FnOnce(&[&'static str]) -> Result<Vec<Fetched>, String>,
) -> Result<Vec<String>, String> {
    let files: Vec<&'static str> = dc_intl::chunk_files(code).collect();
    if files.is_empty() {
        return Err(format!("no catalog chunk for {code}"));
    }
    let mut jsons: Vec<Option<String>> = files
        .iter()
        .map(|file| cache_path(file).and_then(|path| std::fs::read_to_string(path).ok()))
        .collect();
    let missing: Vec<&'static str> = files
        .iter()
        .zip(&jsons)
        .filter(|(_, json)| json.is_none())
        .map(|(file, _)| *file)
        .collect();
    let mut failed = 0;
    for (file, fetched) in fetch_all(&missing)? {
        match fetched {
            Ok(json) => {
                if let Some(path) = cache_path(file) {
                    let partial = path.with_extension("part");
                    if std::fs::write(&partial, &json).is_ok() {
                        let _ = std::fs::rename(&partial, &path);
                    }
                }
                if let Some(slot) = files.iter().position(|known| *known == file) {
                    jsons[slot] = Some(json);
                }
            }
            Err(error) => {
                failed += 1;
                tracing::warn!(file, %error, "interface catalog chunk unavailable");
            }
        }
    }
    // Without the main catalog (module 802249's, the first) the locale stays en-US.
    if jsons[0].is_none() {
        return Err(dc_intl::msg!("start.no-language", failed = failed, total = files.len()));
    }
    Ok(jsons.into_iter().flatten().collect())
}

/// A chunk file and its catalog's JSON, or why it could not be had.
type Fetched = (&'static str, Result<String, String>);

/// The chunks' catalogs, fetched at the same time.
fn fetch_all(files: &[&'static str]) -> Result<Vec<Fetched>, String> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let client = std::sync::Arc::new(
        dc_http::Client::new(
            dc_proto::secrets::Token::new(""),
            dc_proto::identity::Identity::new(),
        )
        .map_err(|error| error.to_string())?,
    );
    Ok(runtime.block_on(async {
        let mut tasks = tokio::task::JoinSet::new();
        for file in files {
            let client = client.clone();
            let file: &'static str = file;
            tasks.spawn(async move {
                let url = format!("{}/assets/{file}", dc_proto::pin::WEBAPP_ORIGIN);
                let result = match client.fetch_public(&url).await {
                    Ok(bytes) => String::from_utf8(bytes)
                        .map_err(|error| error.to_string())
                        .and_then(|source| {
                            dc_intl::catalog_json(&source)
                                .ok_or_else(|| format!("{file} holds no catalog"))
                        }),
                    Err(error) => Err(error.to_string()),
                };
                (file, result)
            });
        }
        let mut out = Vec::new();
        while let Some(done) = tasks.join_next().await {
            if let Ok(done) = done {
                out.push(done);
            }
        }
        out
    }))
}

#[cfg(test)]
mod tests {
    use super::scan;
    use std::collections::BTreeMap;

    fn sources() -> BTreeMap<String, String> {
        scan::shown_sources(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".."))
    }

    fn rules() -> scan::Rules {
        scan::Rules::read(
            include_str!("../../tests/intl/places.txt"),
            include_str!("../../tests/intl/allowed.txt"),
        )
    }

    /// Every text an en-US message reads, whole or as a part of it, goes through the catalog. A new one fails here:
    /// give it to `dc_intl::tr`, `dc_intl::t!` or `ui::message_text`, or say in `tests/intl/places.txt` why nobody
    /// reads it (`cargo xtask literals --kind ab` prints the same list).
    #[test]
    fn no_text_with_a_message_stays_english() {
        let (sources, rules, catalog) = (sources(), rules(), scan::Catalog::read());
        let tests = scan::test_files(&sources);
        let found: Vec<String> = sources
            .iter()
            .filter(|(file, _)| !tests.contains(*file))
            .flat_map(|(file, source)| scan::untranslated(file, source, &rules, &catalog))
            .filter(|found| found.kind != scan::Kind::Own)
            .map(|found| {
                format!(
                    "{}:{} [{}] {:?} {:?}",
                    found.file,
                    found.literal.line,
                    found.literal.place.name(),
                    found.literal.text,
                    found.keys
                )
            })
            .collect();
        assert!(found.is_empty(), "{} texts stay English: {found:#?}", found.len());
    }

    /// gravecord's own texts have a message too (`crates/dc-intl/data/own`). `tests/intl/unread.txt` lists the ones that
    /// have none because nobody reads them in the client: a file, a tab and the text with its
    /// line breaks as `\n`.
    #[test]
    fn every_own_text_has_a_message() {
        let (sources, rules, catalog) = (sources(), rules(), scan::Catalog::read());
        let tests = scan::test_files(&sources);
        let unread: std::collections::BTreeSet<&str> =
            include_str!("../../tests/intl/unread.txt").lines().filter(|line| !line.starts_with('#')).collect();
        let mut seen = std::collections::BTreeSet::new();
        let mut found = Vec::new();
        for (file, source) in sources.iter().filter(|(file, _)| !tests.contains(*file)) {
            for text in scan::untranslated(file, source, &rules, &catalog) {
                if text.kind != scan::Kind::Own {
                    continue;
                }
                let line = format!("{file}\t{}", text.literal.text.replace('\\', r"\\").replace('\r', "").replace('\n', r"\n"));
                if unread.contains(line.as_str()) {
                    seen.insert(line);
                } else {
                    found.push(format!("{file}:{} [{}] {:?}", text.literal.line, text.literal.place.name(), text.literal.text));
                }
            }
        }
        assert!(
            found.is_empty(),
            "give each a line in every file of crates/dc-intl/data/own and look it up with dc_intl::tr or dc_intl::t, or \
             say in tests/intl/places.txt or unread.txt that nobody reads it: {found:#?}"
        );
        let gone: Vec<&&str> = unread.iter().filter(|line| !seen.contains(**line)).collect();
        assert!(gone.is_empty(), "these are not in the code any more, take them out of tests/intl/unread.txt: {gone:#?}");
    }

    /// An own message is looked up by its key, or by its English text where no official message reads the same.
    #[test]
    fn every_own_message_is_used() {
        let sources = sources();
        let own: serde_json::Map<String, serde_json::Value> = serde_json::from_str(dc_intl::en_us_json()[1]).unwrap();
        let texts: std::collections::HashSet<String> =
            sources.values().flat_map(|source| scan::literals(source)).map(|literal| literal.text).collect();
        // A text drawn in parts stands in the source as its parts.
        let in_parts = |key: &str| {
            include_str!("../../crates/dc-intl/data/own/en-US.txt")
                .lines()
                .filter_map(|line| line.split_once(" = "))
                .find(|(known, _)| *known == key)
                .is_some_and(|(_, message)| {
                    message.contains("</") && message.split(['<', '>']).step_by(2).all(|part| texts.contains(part))
                })
        };
        let unused: Vec<&String> = own
            .keys()
            .filter(|key| {
                let by_text = dc_intl::en_us_text(key)
                    .is_some_and(|text| dc_intl::keys_of(text).any(|known| known == *key) && texts.contains(text));
                !by_text && !texts.contains(*key) && !in_parts(key)
            })
            .collect();
        assert!(unused.is_empty(), "nothing looks these up: {unused:#?}");
    }

    /// `settings/pages.rs` holds en-US texts, so whatever draws a field of it looks the field up.
    #[test]
    fn the_fields_of_a_settings_page_are_looked_up_where_they_are_drawn() {
        let sources = sources();
        let render = &sources["ui/settings/render.rs"];
        for field in ["title", "group", "legend", "label"] {
            assert!(!render.contains(&format!(".child({field})")), "{field} is drawn in English");
        }
        let voice = &sources["ui/settings/voice.rs"];
        let body = |name: &str| {
            let start = voice.find(&format!("fn {name}(")).unwrap();
            &voice[start..start + voice[start..].find("\n    }").unwrap()]
        };
        assert_eq!(body("slider_row").matches("label_text(").count(), 2);
        assert_eq!(body("slider_row").matches("label_text(dc_intl::tr(label))").count(), 2);
        assert!(body("accordion_subtitle").contains(".map(dc_intl::tr)"));
    }

    /// A log line, a page's name or a setting's key is the same in every language.
    #[test]
    fn no_name_of_the_code_is_translated() {
        let (sources, rules) = (sources(), rules());
        let found: Vec<String> = sources
            .iter()
            .flat_map(|(file, source)| {
                scan::misplaced(file, source, &rules)
                    .into_iter()
                    .map(move |literal| format!("{file}:{} {:?}", literal.line, literal.text))
            })
            .collect();
        assert!(found.is_empty(), "nobody reads these, leave them as they are: {found:#?}");
    }

    #[test]
    fn a_lookup_where_a_name_is_meant_is_found() {
        let rules = scan::Rules::read("hidden .open_page\nhidden log\nhidden wire.rs *\n", "");
        let lines = |file: &str, source: &str| -> Vec<usize> {
            scan::misplaced(file, source, &rules).iter().map(|literal| literal.line).collect()
        };
        let source = concat!(
            "fn view() {\n",
            "    this.open_page(dc_intl::tr(\"Settings\"), cx);\n",
            "    log(if on { dc_intl::t(\"w4m945\") } else { \"\" });\n",
            "    this.open_page(\"Settings\", cx);\n",
            "    div().child(dc_intl::tr(\"Settings\")).on_click(|this| this.open_page(\"Settings\"));\n",
            "}\n",
        );
        assert_eq!(lines("view.rs", source), [2, 3]);
        assert_eq!(lines("wire.rs", source), [2, 3, 5]);
    }

    /// Capitals follow the language: `to_uppercase` makes "BIRLIKTE" of the Turkish "Birlikte", `dc_intl::uppercase`
    /// "BİRLİKTE". A single letter (an avatar's initial) is a name's, not a text.
    #[test]
    fn a_text_is_drawn_in_the_capitals_of_the_language() {
        let mut plain = Vec::new();
        for (file, source) in sources() {
            let lines: Vec<&str> = source.lines().collect();
            for (index, line) in lines.iter().enumerate() {
                if !line.contains(".to_uppercase()") {
                    continue;
                }
                let call = whole_chain(&lines[..=index]);
                let shown = call.contains(".child(") || call.contains("dc_intl::");
                let letter = call.contains(".next()") || call.contains(".take(1)");
                if shown && !letter {
                    plain.push(format!("{file}:{} {}", index + 1, line.trim()));
                }
            }
        }
        assert!(plain.is_empty(), "use dc_intl::uppercase: {plain:#?}");
    }

    /// The last of `lines` with the lines above it that its chain of calls began on.
    fn whole_chain(lines: &[&str]) -> String {
        let indent = |line: &str| line.len() - line.trim_start().len();
        let Some((last, above)) = lines.split_last() else {
            return String::new();
        };
        let mut chain = vec![last.trim()];
        if last.trim_start().starts_with('.') {
            for line in above.iter().rev().filter(|line| !line.trim().is_empty()) {
                chain.push(line.trim());
                if indent(line) < indent(last) || line.trim_start().starts_with("let ") {
                    break;
                }
            }
        }
        chain.reverse();
        chain.join(" ")
    }

    #[test]
    fn a_chain_is_read_from_its_first_line() {
        let label = ["let a = 1;", "let label = if new {", "    dc_intl::t(\"KEY\")", "}", ".to_lowercase();"];
        assert_eq!(whole_chain(&label), "let label = if new { dc_intl::t(\"KEY\") } .to_lowercase();");
        let letter = [".child(", "    name", "        .chars()", "        .next()", "        .to_lowercase()"];
        assert_eq!(whole_chain(&letter), "name .chars() .next() .to_lowercase()");
        assert_eq!(whole_chain(&["let a = 1;", "text.to_lowercase()"]), "text.to_lowercase()");
    }

    /// A literal given to `tr` or to a field's placeholder is a message's whole text, or the lookup finds nothing.
    #[test]
    fn every_literal_given_to_tr_is_a_message() {
        let mut looked_up = 0;
        let mut unknown = Vec::new();
        for (file, source) in sources() {
            for literal in scan::literals(&source) {
                let known = match &literal.place {
                    scan::Place::Call(name, 0) if name == "tr" || name == "dc_intl::tr" => {
                        dc_intl::keys_of(&literal.text).next().is_some()
                    }
                    scan::Place::Call(name, 0) if name.ends_with("set_placeholder_message") => {
                        dc_intl::keys_of(&literal.text).next().is_some()
                    }
                    scan::Place::Call(name, 0) if name.ends_with("set_placeholder_key") => {
                        dc_intl::has_key(&literal.text)
                    }
                    _ => continue,
                };
                looked_up += 1;
                if !known {
                    unknown.push(format!("{file}:{} {:?}", literal.line, literal.text));
                }
            }
        }
        assert!(looked_up > 1000, "{looked_up} literals");
        assert!(unknown.is_empty(), "no en-US message: {unknown:#?}");
    }

    fn found(source: &str) -> Vec<(char, usize, String)> {
        let rules = scan::Rules::read(
            "translates tr\nhidden .id\nhidden json!\ndrawn example.rs const DRAWN\nown example.rs fn half\n",
            "Nitro\nother.rs\tMute\n",
        );
        scan::untranslated("example.rs", source, &rules, &scan::Catalog::read())
            .into_iter()
            .map(|found| (found.kind.letter(), found.literal.line, found.literal.text))
            .collect()
    }

    #[test]
    fn the_scan_finds_a_text_wherever_it_is_written() {
        let source = concat!(
            "const LABELS: [&str; 1] = [\"Settings\"];\n",
            "fn view() {\n",
            "    div().child(\"Settings\");\n",
            "    let row = Row { label: \"Settings\".into(), on };\n",
            "    toast(if on { \"Mute\" } else { \"Unmute\" });\n",
            "    div().child(format!(\"{name} is typing...\"));\n",
            "    div().child(\"Nobody else wrote this sentence before\");\n",
            // The arm before `_` ends in a comma like the parts of a pattern do.
            "    match kind { 1 => \"Mute\", _ => \"\" };\n",
            "    match kind { 1 => (0, \"Unmute\"), _ => (1, \"\") };\n",
            "    match kind { 1 => \"Settings\", _ if on => \"\", _ => \"\" };\n",
            "}\n",
        );
        let lines: Vec<_> = found(source).into_iter().map(|(kind, line, _)| (kind, line)).collect();
        assert_eq!(lines, [('a', 1), ('a', 3), ('a', 4), ('a', 5), ('a', 5), ('b', 6), ('c', 7), ('a', 8), ('a', 9), ('a', 10)]);
    }

    #[test]
    fn the_scan_leaves_what_is_translated_or_never_read() {
        let source = concat!(
            "const DRAWN: [&str; 1] = [\"Settings\"];\n",
            "fn view() {\n",
            "    // \"Settings\"\n",
            "    div().child(dc_intl::tr(if on { \"Mute\" } else { \"Unmute\" }));\n",
            "    if label == \"Settings\" {}\n",
            "    match label { \"Settings\" => 1, _ => 2 };\n",
            "    match pair { (\"Settings\", _) => 1, (_, (\"Mute\", _), _) => 2, (\"Unmute\", _,) => 3, _ => 4 };\n",
            "    div().id(\"Settings\").child(\"Nitro\");\n",
            "    send(json!({ \"name\": \"Settings\" }));\n",
            "}\n",
            "#[cfg(test)]\nmod tests {\n    fn t() { div().child(\"Settings\"); }\n}\n",
            "#[cfg(all(test, feature = \"capture\"))]\nmod more {\n    fn t() { div().child(\"Settings\"); }\n}\n",
        );
        assert_eq!(found(source), []);
        // A checkout with CRLF reads the same.
        assert_eq!(found(&source.replace('\n', "\r\n")), []);
    }

    /// `tr` knows a message only as the catalog writes it, so a place that hands its text to `tr` does not help a text
    /// without the message's tags, with another apostrophe or with the values already in it.
    #[test]
    fn a_text_copied_without_its_tags_or_with_its_values_is_found() {
        for (text, key) in [
            ("What's next?", "wx/o8Y"),
            ("Here is something you should do!", "/Nhi8R"),
            ("You haven't banned anybody... but if and when you must, do not hesitate!", "zfCsAw"),
            ("50MB File Uploads", "aFRl53"),
            ("Must also be registered on Discord for longer than 5 minutes.", "VS14ga"),
            ("User was kicked from the server.", "9wzHDV"),
            ("Bans by default are by account and IP. A user can circumvent an IP ban by using a proxy. Ban circumvention can be made very hard by enabling phone verification in ", "JcZ36i"),
            ("INTRODUCING DISCORD ORBS", "BCBIlp"),
            ("@everyone \u{2022} applies to all server members", "JwYI3O"),
        ] {
            let source = format!("const DRAWN: [&str; 1] = [{text:?}];\nfn view() {{ div().child({text:?}); }}\n");
            let rules = scan::Rules::read("drawn example.rs const DRAWN\n", "");
            let found: Vec<_> = scan::untranslated("example.rs", &source, &rules, &scan::Catalog::read())
                .into_iter()
                .map(|found| (found.kind.letter(), found.literal.line, found.keys.contains(&key)))
                .collect();
            assert_eq!(found, [('b', 1, true), ('b', 2, true)], "{text}");
        }
        assert_eq!(
            found("fn view() { div().child(format!(\"{free} of {total} {word} available\")); }"),
            [('b', 1, "{free} of {total} {word} available".to_owned())]
        );
        for text in ["{count} players", "{name} blocked", "{hours}h", "new-channel"] {
            let source = format!("fn view() {{ toast(format!({text:?})); }}");
            assert_eq!(found(&source).len(), 1, "{text}");
        }
        for text in ["{dir}/{name}", "#{name}", "{rate}x", "{size}MB", "some-id"] {
            let source = format!("fn view() {{ toast(format!({text:?})); }}");
            assert_eq!(found(&source), [], "{text}");
        }
        assert_eq!(found("fn view() { text(format!(\"Level {tier}\")); }"), [('b', 1, "Level {tier}".to_owned())]);
        assert_eq!(found("fn tab() { tab(\"GIFs\"); }"), [('a', 1, "GIFs".to_owned())]);
        // One form of a message that counts, also in a table; a unit or a word of the code is not one.
        for (source, line) in [
            ("fn votes(count: u64) -> String {\n    format!(\"{count} votes\")\n}\n", 2),
            ("fn one() -> String {\n    \"1 vote\".to_owned()\n}\n", 2),
            ("fn guild(name: &str) -> String {\n    format!(\"1 Friend in {name}\")\n}\n", 2),
        ] {
            let kinds: Vec<_> = found(source).into_iter().map(|(kind, at, _)| (kind, at)).collect();
            assert_eq!(kinds, [('b', line)], "{source}");
        }
        assert_eq!(found("fn view() { toast(format!(\"{size} ms\")); }"), []);
        // Another sentence between the words of a message is not its value.
        assert_eq!(
            found("fn view() { div().child(\"User lost all of their things and was kicked from the server.\"); }"),
            [('c', 1, "User lost all of their things and was kicked from the server.".to_owned())]
        );
    }

    /// A piece of a text of the client's own is not the message that happens to read like it.
    #[test]
    fn a_place_can_be_the_clients_own() {
        let source = "fn half() -> &'static str {\n    \"Settings\"\n}\n";
        assert_eq!(found(source), [('c', 2, "Settings".to_owned())]);
    }

    #[test]
    fn a_template_reads_as_words_around_holes() {
        assert_eq!(
            scan::skeleton("{{x}} {a}{b} left"),
            format!("{{x}} {} left", dc_intl::TEMPLATE_HOLE)
        );
    }

    /// The fetch of a normal run, stood in for: the main catalog arrives (the other chunks fail), the locale installs
    /// and its messages read from it; nothing is written to the disk cache.
    #[test]
    fn a_fetched_catalog_installs_its_locale() {
        let key = dc_intl::keys_of("Settings")
            .next()
            .expect("Settings is a message");
        let mut asked = Vec::new();
        let result = super::load_from(
            "lt",
            |_| None,
            |files| {
                asked = files.to_vec();
                Ok(files
                    .iter()
                    .enumerate()
                    .map(|(index, file)| {
                        let json = if index == 0 {
                            Ok(format!("{{\"{key}\":[\"Nustatymai\"]}}"))
                        } else {
                            Err("offline".to_owned())
                        };
                        (*file, json)
                    })
                    .collect())
            },
        );
        assert_eq!(result, Ok(()));
        assert_eq!(asked, dc_intl::chunk_files("lt").collect::<Vec<_>>());
        assert!(dc_intl::is_loaded("lt"));
        assert_eq!(dc_intl::t_in("lt", key), Some("Nustatymai"));
    }

    /// A fetch that fails leaves the locale uninstalled: its frames show en-US (`MessageLoader.get`'s fallback) and a
    /// later choice of the locale tries again.
    #[test]
    fn a_failed_fetch_falls_back_to_english() {
        let result = super::load_from(
            "fi",
            |_| None,
            |files| {
                Ok(files
                    .iter()
                    .map(|file| (*file, Err("offline".to_owned())))
                    .collect())
            },
        );
        assert!(result.is_err(), "{result:?}");
        assert!(!dc_intl::is_loaded("fi"));
        let key = dc_intl::keys_of("Settings")
            .next()
            .expect("Settings is a message");
        assert_eq!(dc_intl::t_in("fi", key), None);
        assert_eq!(dc_intl::en_us_text(key), Some("Settings"));
        let error = super::load_from("fi", |_| None, |_| Err("no network".to_owned()));
        assert_eq!(error, Err("no network".to_owned()));
    }

    #[test]
    fn locale_stacks_follow_the_css() {
        assert_eq!(super::primary_stack("ru"), super::primary_stack("en-US"));
        assert!(super::primary_stack("ja").contains(&"MS PGothic"));
        assert_eq!(super::primary_stack("zh-TW")[0], "Microsoft JhengHei");
        assert!(super::primary_stack("ko").contains(&"Malgun Gothic"));
    }
}
