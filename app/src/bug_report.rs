//! The report file of Settings > Gravecord > Report a Bug: the logs that say what went wrong, the crash log, the
//! version and what holds the memory, in one zip.

pub(crate) mod memory;

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The runs that go in: this one, and two before it for a problem that needed a restart.
const APP_LOGS: usize = 3;
const VOICE_LOGS: usize = 2;
/// A long log goes in with its start (what the app runs on) and its end (what went wrong).
const HEAD: u64 = 1024 * 1024;
const TAIL: u64 = 15 * 1024 * 1024;

/// A report on the disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub path: PathBuf,
    pub bytes: u64,
}

/// The files of a report as (name in the zip, path), those that exist.
fn sources(data: &Path) -> Vec<(String, PathBuf)> {
    let newest = |folder: &str, count: usize| {
        crate::logging::log_files(&data.join(folder))
            .into_iter()
            .take(count)
            .filter_map(|path| {
                let name = path.file_name()?.to_str()?.to_owned();
                Some((format!("{folder}/{name}"), path))
            })
            .collect::<Vec<_>>()
    };
    let mut files = newest("logs", APP_LOGS);
    files.extend(newest("voice", VOICE_LOGS));
    let crash = data.join("panic.log");
    if crash.is_file() {
        files.push(("panic.log".to_owned(), crash));
    }
    files
}

fn system() -> String {
    #[cfg(windows)]
    {
        format!("Windows {}", dc_proto::identity::System::detect().os_version)
    }
    #[cfg(not(windows))]
    {
        std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|text| {
                text.lines()
                    .find_map(|line| line.strip_prefix("PRETTY_NAME="))
                    .map(|name| name.trim_matches('"').to_owned())
            })
            .unwrap_or_else(|| std::env::consts::OS.to_owned())
    }
}

/// The version as a report names it, with its commit.
pub fn build() -> String {
    format!(
        "{} ({})",
        crate::updater::current_version(),
        crate::provenance::short()
    )
}

fn about(now: chrono::DateTime<chrono::Local>) -> String {
    format!(
        "gravecord {}\n{} {}\nsaved {}\n",
        build(),
        system(),
        std::env::consts::ARCH,
        now.format("%Y-%m-%d %H:%M:%S %:z")
    ) + &crate::plugins::with(plugins_on)
}

/// The ids of the plugins that are on: a plugin draws and asks for things the app alone does not.
fn plugins_on(state: &crate::plugins::State) -> String {
    let on = state.on_ids();
    if on.is_empty() {
        return "no plugins on\n".to_owned();
    }
    let master = if state.master { "" } else { " (all held off)" };
    format!("plugins on{master}: {}\n", on.join(", "))
}

/// The file, or its first `head` and last `tail` bytes with a line between them that says what is missing.
fn read_ends(path: &Path, head: u64, tail: u64) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let mut out = Vec::new();
    if length <= head + tail {
        // The running log grows while it is read.
        file.take(head + tail).read_to_end(&mut out)?;
        return Ok(out);
    }
    Read::by_ref(&mut file).take(head).read_to_end(&mut out)?;
    out.extend_from_slice(
        format!("\n... {} bytes left out ...\n", length - head - tail).as_bytes(),
    );
    file.seek(SeekFrom::Start(length - tail))?;
    file.take(tail).read_to_end(&mut out)?;
    Ok(out)
}

/// A zip of whole files in memory: names in UTF-8, every entry deflated.
struct Zip<W: Write> {
    out: W,
    offset: u32,
    central: Vec<u8>,
    entries: u16,
    /// MS-DOS time and date of every entry.
    stamp: (u16, u16),
}

impl<W: Write> Zip<W> {
    fn new(out: W, now: chrono::DateTime<chrono::Local>) -> Self {
        use chrono::{Datelike, Timelike};
        let time = now.hour() << 11 | now.minute() << 5 | (now.second() / 2);
        let date = ((now.year() - 1980).clamp(0, 127) as u32) << 9 | now.month() << 5 | now.day();
        Self {
            out,
            offset: 0,
            central: Vec::new(),
            entries: 0,
            stamp: (time as u16, date as u16),
        }
    }

    fn add(&mut self, name: &str, data: &[u8]) -> io::Result<()> {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let mut encoder =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(data)?;
        let packed = encoder.finish()?;
        // What the local and the central header share: version 2.0, UTF-8 names, deflate, time, sizes.
        let mut shared = Vec::with_capacity(26);
        for field in [20, 1 << 11, 8, self.stamp.0, self.stamp.1] {
            shared.extend_from_slice(&u16::to_le_bytes(field));
        }
        for field in [crc.sum(), packed.len() as u32, data.len() as u32] {
            shared.extend_from_slice(&field.to_le_bytes());
        }
        shared.extend_from_slice(&(name.len() as u16).to_le_bytes());
        shared.extend_from_slice(&0u16.to_le_bytes());

        self.out.write_all(b"PK\x03\x04")?;
        self.out.write_all(&shared)?;
        self.out.write_all(name.as_bytes())?;
        self.out.write_all(&packed)?;

        self.central.extend_from_slice(b"PK\x01\x02");
        self.central.extend_from_slice(&20u16.to_le_bytes());
        self.central.extend_from_slice(&shared);
        // No comment, the first disk, no attributes.
        self.central.extend_from_slice(&[0; 10]);
        self.central.extend_from_slice(&self.offset.to_le_bytes());
        self.central.extend_from_slice(name.as_bytes());
        self.offset += (4 + shared.len() + name.len() + packed.len()) as u32;
        self.entries += 1;
        Ok(())
    }

    fn finish(mut self) -> io::Result<W> {
        self.out.write_all(&self.central)?;
        self.out.write_all(b"PK\x05\x06\0\0\0\0")?;
        self.out.write_all(&self.entries.to_le_bytes())?;
        self.out.write_all(&self.entries.to_le_bytes())?;
        self.out.write_all(&(self.central.len() as u32).to_le_bytes())?;
        self.out.write_all(&self.offset.to_le_bytes())?;
        self.out.write_all(&0u16.to_le_bytes())?;
        Ok(self.out)
    }
}

/// Writes a report of the logs in `data` into `folder`, with the lines of `slow_turns` in `slow`, the text of
/// [`memory`] and the `crashes` Windows noted. A file that cannot be read is named in it and left out.
fn write(
    data: &Path,
    folder: &Path,
    slow: Option<String>,
    memory: String,
    crashes: Option<String>,
) -> io::Result<Saved> {
    let now = chrono::Local::now();
    let mut about = about(now);
    let mut files = Vec::new();
    for (name, path) in sources(data) {
        match read_ends(&path, HEAD, TAIL) {
            Ok(content) => files.push((name, content)),
            Err(error) => about.push_str(&format!("{name} could not be read: {error}\n")),
        }
    }
    if files.is_empty() {
        about.push_str("there was no log to put in\n");
    }
    // The moments the window was stuck, also when no log was written.
    if let Some(lines) = slow {
        files.push(("slow.txt".to_owned(), lines.into_bytes()));
    }
    files.push(("memory.txt".to_owned(), memory.into_bytes()));
    if let Some(lines) = crashes {
        files.push(("crashes.txt".to_owned(), lines.into_bytes()));
    }
    std::fs::create_dir_all(folder)?;
    let path = folder.join(format!("gravecord-report-{}.zip", now.format("%Y-%m-%d-%H%M%S")));
    let mut zip = Zip::new(Vec::new(), now);
    zip.add("about.txt", about.as_bytes())?;
    for (name, content) in &files {
        zip.add(name, content)?;
    }
    let bytes = zip.finish()?;
    std::fs::write(&path, &bytes)?;
    Ok(Saved {
        path,
        bytes: bytes.len() as u64,
    })
}

/// Saves a report to the Downloads folder, or next to the logs when there is none. `held`: what the main view holds.
pub(crate) fn save(held: &memory::Held) -> Result<Saved, String> {
    crate::logging::drain();
    let data = crate::storage::data_dir().ok_or("there is no data folder")?;
    // Before the logs are in memory.
    let memory = memory::text(held, &data);
    let folder = crate::storage::home_dir()
        .map(|home| home.join("Downloads"))
        .filter(|folder| folder.is_dir() && !crate::storage::is_capture_run())
        .unwrap_or_else(|| data.join("reports"));
    #[cfg(windows)]
    let crashes = crate::crash::noted_by_windows();
    #[cfg(not(windows))]
    let crashes = None;
    write(&data, &folder, crate::slow_turns::kept(), memory, crashes)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gravecord-report-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The entries of a zip, read by its central directory as an unpacker reads it.
    fn entries(zip: &[u8]) -> Vec<(String, Vec<u8>)> {
        let u16_at = |at: usize| u16::from_le_bytes(zip[at..at + 2].try_into().unwrap()) as usize;
        let u32_at = |at: usize| u32::from_le_bytes(zip[at..at + 4].try_into().unwrap()) as usize;
        let end = zip.len() - 22;
        assert_eq!(&zip[end..end + 4], b"PK\x05\x06");
        let mut at = u32_at(end + 16);
        assert_eq!(at + u32_at(end + 12), end);
        let mut out = Vec::new();
        for _ in 0..u16_at(end + 10) {
            assert_eq!(&zip[at..at + 4], b"PK\x01\x02");
            let (crc, packed, size) = (u32_at(at + 16), u32_at(at + 20), u32_at(at + 24));
            let name_length = u16_at(at + 28);
            let local = u32_at(at + 42);
            let name = String::from_utf8(zip[at + 46..at + 46 + name_length].to_vec()).unwrap();
            assert_eq!(&zip[local..local + 4], b"PK\x03\x04");
            assert_eq!(zip[local + 4..local + 30], zip[at + 6..at + 32]);
            let from = local + 30 + name_length;
            let mut content = Vec::new();
            flate2::read::DeflateDecoder::new(&zip[from..from + packed])
                .read_to_end(&mut content)
                .unwrap();
            assert_eq!(content.len(), size);
            let mut sum = flate2::Crc::new();
            sum.update(&content);
            assert_eq!(sum.sum() as usize, crc);
            out.push((name, content));
            at += 46 + name_length;
        }
        out
    }

    #[test]
    fn a_report_holds_the_newest_logs_the_crash_and_the_version() {
        let data = scratch("data");
        std::fs::create_dir_all(data.join("logs")).unwrap();
        let start = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
        for run in 0..5u64 {
            let path = data.join(format!("logs/gravecord-{run}.log"));
            std::fs::write(&path, format!("run {run}\n")).unwrap();
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(start + std::time::Duration::from_secs(run))
                .unwrap();
        }
        std::fs::write(data.join("panic.log"), "it fell over").unwrap();
        std::fs::write(data.join("settings.json"), "not for a report").unwrap();
        let slow = Some("busy for 80 ms\n".to_owned());
        let memory = memory::text(&memory::tests::held(), &data);
        let crashes = Some("a crash\n".to_owned());
        let saved = write(&data, &data.join("out"), slow, memory, crashes).unwrap();
        let zip = std::fs::read(&saved.path).unwrap();
        assert_eq!(zip.len() as u64, saved.bytes);
        let found = entries(&zip);
        let names: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "about.txt",
                "logs/gravecord-4.log",
                "logs/gravecord-3.log",
                "logs/gravecord-2.log",
                "panic.log",
                "slow.txt",
                "memory.txt",
                "crashes.txt"
            ]
        );
        assert!(String::from_utf8_lossy(&found[0].1).contains(&build()));
        assert_eq!(found[1].1, b"run 4\n");
        assert_eq!(found[4].1, b"it fell over");
        assert_eq!(found[5].1, b"busy for 80 ms\n");
        let memory = String::from_utf8_lossy(&found[6].1);
        assert!(memory.contains("images.decoded") && memory.contains("== data folder"), "{memory}");
        assert_eq!(found[7].1, b"a crash\n");
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn a_report_names_the_plugins_that_are_on() {
        let mut state = crate::plugins::State::default();
        for id in state.on_ids() {
            state.set_enabled(id, false);
        }
        assert_eq!(plugins_on(&state), "no plugins on\n");
        state.set_enabled("Dragify", true);
        state.set_enabled("GifCollections", true);
        let line = plugins_on(&state);
        assert!(line.starts_with("plugins on: ") && line.ends_with('\n'), "{line}");
        assert!(line.contains("Dragify") && line.contains("GifCollections"), "{line}");
        state.master = false;
        assert!(plugins_on(&state).starts_with("plugins on (all held off): "));
    }

    #[test]
    fn a_report_without_logs_says_so() {
        let data = scratch("empty");
        let saved = write(&data, &data.join("out"), None, String::new(), None).unwrap();
        let found = entries(&std::fs::read(&saved.path).unwrap());
        assert_eq!(found.len(), 2);
        assert!(String::from_utf8_lossy(&found[0].1).contains("no log"));
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn a_long_log_keeps_its_start_and_its_end() {
        let data = scratch("long");
        let path = data.join("a.log");
        std::fs::write(&path, "0123456789abcdefghij").unwrap();
        assert_eq!(read_ends(&path, 10, 10).unwrap(), b"0123456789abcdefghij");
        assert_eq!(
            read_ends(&path, 3, 4).unwrap(),
            b"012\n... 13 bytes left out ...\nghij"
        );
        std::fs::remove_dir_all(&data).unwrap();
    }
}
