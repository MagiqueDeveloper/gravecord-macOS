use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

#[path = "src/own.rs"]
mod own;

#[derive(Clone, Copy)]
struct RawEntry {
    key_off: u32,
    raw_off: u32,
    raw_len: u16,
    key_len: u8,
}

fn skip_ws(bytes: &[u8], pos: &mut usize) {
    while let Some(&b) = bytes.get(*pos) {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            *pos += 1;
        } else {
            break;
        }
    }
}

fn expect_byte(bytes: &[u8], pos: &mut usize, expected: u8) {
    let actual = bytes.get(*pos).copied();
    assert_eq!(
        actual,
        Some(expected),
        "expected {:?} at byte {} in en-US.json, got {:?}",
        expected as char,
        *pos,
        actual.map(|b| b as char),
    );
    *pos += 1;
}

fn expect_literal(bytes: &[u8], pos: &mut usize, lit: &[u8]) {
    assert!(
        bytes.get(*pos..*pos + lit.len()) == Some(lit),
        "expected literal {:?} at byte {} in en-US.json",
        std::str::from_utf8(lit).unwrap_or("?"),
        *pos,
    );
    *pos += lit.len();
}

fn scan_string(bytes: &[u8], pos: &mut usize) -> (usize, usize, bool) {
    expect_byte(bytes, pos, b'"');
    let start = *pos;
    let mut escaped = false;
    while let Some(&b) = bytes.get(*pos) {
        match b {
            b'"' => {
                let end = *pos;
                *pos += 1;
                return (start, end, escaped);
            }
            b'\\' => {
                escaped = true;
                *pos += 1;
                let esc = *bytes
                    .get(*pos)
                    .unwrap_or_else(|| panic!("unterminated escape at byte {}", *pos));
                match esc {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => *pos += 1,
                    b'u' => {
                        let hex_end = *pos + 5;
                        let hex = bytes
                            .get(*pos + 1..hex_end)
                            .unwrap_or_else(|| panic!("short \\u escape at byte {}", *pos));
                        assert!(
                            hex.iter().all(u8::is_ascii_hexdigit),
                            "invalid \\u escape at byte {}",
                            *pos,
                        );
                        *pos = hex_end;
                    }
                    other => panic!("invalid JSON escape \\x{other:02x} at byte {}", *pos),
                }
            }
            0x00..=0x1f => panic!("unescaped control byte 0x{b:02x} at byte {}", *pos),
            _ => *pos += 1,
        }
    }
    panic!("unterminated JSON string starting at byte {start}");
}

fn scan_number(bytes: &[u8], pos: &mut usize) {
    if bytes.get(*pos) == Some(&b'-') {
        *pos += 1;
    }
    match bytes.get(*pos).copied() {
        Some(b'0') => *pos += 1,
        Some(b'1'..=b'9') => {
            *pos += 1;
            while matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
                *pos += 1;
            }
        }
        _ => panic!("invalid JSON number at byte {}", *pos),
    }
    if bytes.get(*pos) == Some(&b'.') {
        *pos += 1;
        assert!(
            matches!(bytes.get(*pos), Some(b'0'..=b'9')),
            "invalid JSON fraction at byte {}",
            *pos,
        );
        while matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
            *pos += 1;
        }
    }
    if matches!(bytes.get(*pos), Some(b'e' | b'E')) {
        *pos += 1;
        if matches!(bytes.get(*pos), Some(b'+' | b'-')) {
            *pos += 1;
        }
        assert!(
            matches!(bytes.get(*pos), Some(b'0'..=b'9')),
            "invalid JSON exponent at byte {}",
            *pos,
        );
        while matches!(bytes.get(*pos), Some(b'0'..=b'9')) {
            *pos += 1;
        }
    }
}

fn scan_value(bytes: &[u8], pos: &mut usize) {
    let first = *bytes
        .get(*pos)
        .unwrap_or_else(|| panic!("unexpected EOF expecting JSON value at byte {}", *pos));
    match first {
        b'"' => {
            let _ = scan_string(bytes, pos);
        }
        b'{' => {
            *pos += 1;
            skip_ws(bytes, pos);
            if bytes.get(*pos) == Some(&b'}') {
                *pos += 1;
                return;
            }
            loop {
                let _ = scan_string(bytes, pos);
                skip_ws(bytes, pos);
                expect_byte(bytes, pos, b':');
                skip_ws(bytes, pos);
                scan_value(bytes, pos);
                skip_ws(bytes, pos);
                match bytes.get(*pos).copied() {
                    Some(b',') => {
                        *pos += 1;
                        skip_ws(bytes, pos);
                    }
                    Some(b'}') => {
                        *pos += 1;
                        return;
                    }
                    other => panic!("expected ',' or '}}' at byte {}, got {other:?}", *pos),
                }
            }
        }
        b'[' => {
            *pos += 1;
            skip_ws(bytes, pos);
            if bytes.get(*pos) == Some(&b']') {
                *pos += 1;
                return;
            }
            loop {
                scan_value(bytes, pos);
                skip_ws(bytes, pos);
                match bytes.get(*pos).copied() {
                    Some(b',') => {
                        *pos += 1;
                        skip_ws(bytes, pos);
                    }
                    Some(b']') => {
                        *pos += 1;
                        return;
                    }
                    other => panic!("expected ',' or ']' at byte {}, got {other:?}", *pos),
                }
            }
        }
        b't' => expect_literal(bytes, pos, b"true"),
        b'f' => expect_literal(bytes, pos, b"false"),
        b'n' => expect_literal(bytes, pos, b"null"),
        b'-' | b'0'..=b'9' => scan_number(bytes, pos),
        other => panic!(
            "unexpected byte 0x{other:02x} at byte {} in en-US.json",
            *pos
        ),
    }
}

fn parse_entries(text: &str) -> Vec<RawEntry> {
    let bytes = text.as_bytes();
    let mut pos = 0;
    let mut entries = Vec::with_capacity(30_000);
    skip_ws(bytes, &mut pos);
    expect_byte(bytes, &mut pos, b'{');
    skip_ws(bytes, &mut pos);
    if bytes.get(pos) == Some(&b'}') {
        pos += 1;
    } else {
        loop {
            let (key_start, key_end, escaped) = scan_string(bytes, &mut pos);
            assert!(
                !escaped,
                "en-US.json contains escaped key at byte {key_start}; expected compact entries"
            );
            skip_ws(bytes, &mut pos);
            expect_byte(bytes, &mut pos, b':');
            skip_ws(bytes, &mut pos);
            let raw_start = pos;
            scan_value(bytes, &mut pos);
            let raw_end = pos;
            entries.push(RawEntry {
                key_off: u32::try_from(key_start).expect("en-US key offset fits u32"),
                raw_off: u32::try_from(raw_start).expect("en-US raw offset fits u32"),
                raw_len: u16::try_from(raw_end - raw_start).expect("en-US raw len fits u16"),
                key_len: u8::try_from(key_end - key_start).expect("en-US key len fits u8"),
            });
            skip_ws(bytes, &mut pos);
            match bytes.get(pos).copied() {
                Some(b',') => {
                    pos += 1;
                    skip_ws(bytes, &mut pos);
                }
                Some(b'}') => {
                    pos += 1;
                    break;
                }
                other => panic!("expected ',' or '}}' at byte {pos} in en-US.json, got {other:?}"),
            }
        }
    }
    skip_ws(bytes, &mut pos);
    assert_eq!(pos, bytes.len(), "trailing bytes after en-US.json object");

    let key_of = |entry: RawEntry| {
        let start = entry.key_off as usize;
        &text[start..start + entry.key_len as usize]
    };
    entries.sort_by(|a, b| key_of(*a).cmp(key_of(*b)));
    for pair in entries.windows(2) {
        let left = key_of(pair[0]);
        let right = key_of(pair[1]);
        assert!(
            left < right,
            "duplicate or unsorted en-US.json key {left:?}"
        );
    }
    entries
}

/// The table of `entries`, each in the source `source_idx`.
fn write_entries(writer: &mut impl Write, entries: &[(u8, RawEntry)]) {
    writeln!(writer, "&[").expect("write entries header");
    for (source_idx, entry) in entries {
        writeln!(
            writer,
            "Entry {{ key_off: {}, raw_off: {}, raw_len: {}, source_idx: {source_idx}, key_len: {} }},",
            entry.key_off, entry.raw_off, entry.raw_len, entry.key_len
        )
        .expect("write entry");
    }
    write!(writer, "]").expect("write entries footer");
}

fn key_in(text: &str, entry: RawEntry) -> &str {
    &text[entry.key_off as usize..][..entry.key_len as usize]
}

/// The messages of a file of own messages: each key with its value in a catalog's JSON form and, when it is plain text,
/// with its text.
fn own_messages(path: &Path) -> Vec<(String, String, Option<String>)> {
    let shown = path.display();
    println!("cargo:rerun-if-changed={shown}");
    let file = fs::read_to_string(path).unwrap_or_else(|error| panic!("read {shown}: {error}"));
    let messages = own::read(&file).unwrap_or_else(|error| panic!("{shown}: {error}"));
    let value = |(key, message): (&str, &str)| {
        let value = own::json(message).unwrap_or_else(|error| panic!("{shown}: {key}: {error}"));
        (key.to_owned(), value, own::literal(message).ok().flatten())
    };
    messages.into_iter().map(value).collect()
}

/// The own messages of a language in the lines `src/own_texts.rs` describes.
fn own_lines(path: &Path, own_keys: &[&str]) -> String {
    let mut values = BTreeMap::new();
    for (key, value, _) in own_messages(path) {
        assert!(values.insert(key.clone(), value).is_none(), "{}: {key} is there twice", path.display());
    }
    let mut lines = String::new();
    for key in own_keys {
        lines.push_str(&values.remove(*key).unwrap_or_default());
        lines.push('\n');
    }
    for (key, value) in values {
        assert!(own::official(&key), "{}: {key} is not in English", path.display());
        lines.push_str(&format!("{key} {value}\n"));
    }
    lines
}

/// Locales that read the own messages of another one, with their own numbers.
const READERS: [(&str, &str); 1] = [("es-419", "es-ES")];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/own.rs");
    println!("cargo:rerun-if-changed=data/own");
    println!("cargo:rerun-if-changed=data/en-US.json.zst");
    let compressed = fs::read("data/en-US.json.zst").expect("read data/en-US.json.zst");
    let decoded = zstd::decode_all(&compressed[..]).expect("decompress data/en-US.json.zst");
    let text = std::str::from_utf8(&decoded).expect("data/en-US.json.zst is UTF-8");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("en-US.json"), text.as_bytes()).expect("write OUT_DIR/en-US.json");

    let own_folder = Path::new("data/own");
    let own_english = own_messages(&own_folder.join("en-US.txt"));
    let values: Vec<String> =
        own_english.iter().map(|(key, value, _)| format!("{}:{value}", own::quoted(key))).collect();
    let own_text = format!("{{{}}}", values.join(","));
    let mut own_literals: Vec<(&str, &str)> =
        own_english.iter().filter_map(|(key, _, text)| Some((text.as_deref()?, key.as_str()))).collect();
    own_literals.sort_unstable();
    fs::write(out_dir.join("own-en-US.json"), &own_text).expect("write OUT_DIR/own-en-US.json");
    let mut entries: Vec<(u8, RawEntry)> = parse_entries(text).into_iter().map(|entry| (0, entry)).collect();
    let own_entries = parse_entries(&own_text);
    entries.extend(own_entries.iter().map(|entry| (1, *entry)));
    let key_of = |(source, entry): (u8, RawEntry)| key_in(if source == 0 { text } else { &own_text }, entry);
    entries.sort_by(|a, b| key_of(*a).cmp(key_of(*b)));
    let table_path = out_dir.join("en-US-entries.rs");
    let file = File::create(&table_path).expect("create OUT_DIR/en-US-entries.rs");
    let mut writer = BufWriter::with_capacity(256 * 1024, file);
    write_entries(&mut writer, &entries);
    writer.flush().expect("flush OUT_DIR/en-US-entries.rs");

    // The other languages of the own messages, and the plain English ones by their text.
    let mut locales: Vec<PathBuf> = fs::read_dir(own_folder)
        .expect("read data/own")
        .map(|file| file.expect("read data/own").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "txt"))
        .collect();
    locales.sort();
    let own_keys: Vec<&str> = own_entries.iter().map(|entry| key_in(&own_text, *entry)).collect();
    let starts: Vec<u32> = own_entries.iter().map(|entry| entry.key_off).collect();
    let mut code = format!("static KEYS: [u32; {}] = {starts:?};\n", starts.len());
    let mut languages = Vec::new();
    for path in locales {
        let locale = path.file_stem().and_then(|name| name.to_str()).expect("a locale's name");
        if locale == "en-US" {
            continue;
        }
        let lines = own_lines(&path, &own_keys);
        let packed = zstd::bulk::compress(lines.as_bytes(), 22).expect("compress own messages");
        let (length, size) = (lines.len(), packed.len());
        let name = format!("PACKED_{}", languages.len());
        let file = format!("own-{locale}.zst");
        fs::write(out_dir.join(&file), packed).expect("write OUT_DIR/own-<locale>.zst");
        code.push_str(&format!(
            "static {name}: [u8; {size}] = *include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{file}\"));\n"
        ));
        let readers = READERS.iter().filter(|(_, read)| *read == locale).map(|(reader, _)| *reader);
        for locale in std::iter::once(locale).chain(readers) {
            languages.push(format!(
                "Language {{ locale: {locale:?}, packed: &{name}, length: {length}, texts: OnceLock::new() }}"
            ));
        }
    }
    let count = languages.len();
    code.push_str(&format!("pub(crate) static LANGUAGES: [Language; {count}] = [{}];\n", languages.join(",\n")));
    fs::write(out_dir.join("own.rs"), code).expect("write OUT_DIR/own.rs");
    fs::write(out_dir.join("own-texts.rs"), format!("&{own_literals:?}")).expect("write OUT_DIR/own-texts.rs");
}
