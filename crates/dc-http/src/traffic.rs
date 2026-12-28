//! What has been downloaded since the start, by what it was for. The app's log says it once a minute, so a report
//! names what used the connection. Calls and streams are not counted here.

use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Answers of the API: messages, profiles.
    Api,
    /// Pictures, GIFs, fonts and lists read whole.
    Picture,
    /// Videos, sounds and other files, streamed or saved.
    File,
    Update,
}

const KINDS: usize = 4;
static RECEIVED: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];

pub fn add(kind: Kind, bytes: usize) {
    RECEIVED[kind as usize].fetch_add(bytes as u64, Ordering::Relaxed);
}

/// Bytes received so far, in the order of [`Kind`].
pub fn received() -> [u64; KINDS] {
    std::array::from_fn(|kind| RECEIVED[kind].load(Ordering::Relaxed))
}

/// `api=12 KiB pictures=3400 KiB files=0 KiB updates=0 KiB`: what arrived since `from`.
pub fn describe_since(from: [u64; KINDS]) -> String {
    let now = received();
    let kib = |kind: Kind| now[kind as usize].saturating_sub(from[kind as usize]) / 1024;
    format!(
        "api={} KiB pictures={} KiB files={} KiB updates={} KiB",
        kib(Kind::Api),
        kib(Kind::Picture),
        kib(Kind::File),
        kib(Kind::Update),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_says_what_came_since_the_last_one() {
        let from = received();
        add(Kind::Update, 5 * 1024 * 1024);
        let line = describe_since(from);
        assert!(line.ends_with("updates=5120 KiB"), "{line}");
    }
}
