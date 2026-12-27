//! Automatic updates. The states and timing follow the official client: the desktop updater reports checking,
//! downloading (`UPDATE_AVAILABLE`), ready (`UPDATE_DOWNLOADED`) and "no update" (`UPDATE_NOT_AVAILABLE`) to the
//! `AutoUpdateStore` (module 596339); the renderer's update manager (module 578152) checks when the connection opens and
//! then every hour (`setInterval(checkForUpdates, HOUR)`); an error (`UPDATE_ERROR`) shows nothing. The title bar's
//! button is in `ui.rs`; its click is `AUTO_UPDATER_QUIT_AND_INSTALL`.
//!
//! gravecord has no Squirrel and puts no file of its own in a release. As P.T.'s updater does, it asks GitHub's REST API
//! for the release (`/repos/{owner}/{repo}/releases/latest`; the Nightly channel that tester builds follow reads the
//! rolling `nightly` pre-release at `/releases/tags/nightly`) and takes the platform's update asset with GitHub's
//! upload digest: `gravecord-setup.exe` on Windows, `gravecord-aarch64-macos.zip` on macOS (a release may carry both).
//! The repository is the workspace's unless the build names another (`GRAVECORD_UPDATE_REPOSITORY`; testers cannot read
//! a private one). The package is downloaded into the app's data folder, checked against the digest and then against
//! the Ed25519-signed update manifest packaging appends to it (`verify_signed`, `dc_release`, key in `release_key.rs`).
//! On Windows the verified setup runs silently with the installer's own arguments (`docs/installer.md`); on macOS the
//! signed zip is stripped to its body, extracted, and a helper swaps `gravecord.app` after this process exits.
//! Settings > Gravecord shows the state, progress, failures and the channel (`ui/settings/tester.rs`). While a package is
//! staged the hourly check goes on: a version newer than the staged one is downloaded and verified beside it, replaces
//! it, and the old file is deleted. The staged package stays installable throughout.
//!
//! The start updates too, before the main window opens (`launch`): a staged setup is installed at once, and the feed
//! is asked with a short deadline; an update it offers downloads behind the update splash, is installed, and the new
//! version starts in place of this one.
//!
//! On Linux the AppImage updates itself the same way (`cargo xtask package-linux --appimage`): the release carries
//! `gravecord-<version>-x86_64.AppImage`, its zsync control file (`.zsync`) and its update manifest (`.manifest`),
//! signed with the same release key. The manifest is checked first; then only the blocks the running AppImage lacks
//! are downloaded (zsync-rs, seeded with the running file) into the data folder, and the result is checked against the
//! manifest's SHA-256. The button replaces the AppImage file in place and starts it once this process has quit. Other
//! Linux copies (the tarball, the Arch package, a source build) are updated by what installed them.
//!
//! Safety rules, each with a test: HTTPS only; the setup URL and every redirect stay on the feed's host (a GitHub feed
//! may also use GitHub's download host); the hash is mandatory; a version that is not newer is ignored (after a
//! channel switch, any other version is taken, since a nightly sorts below its stable release); a missing feed
//! (404) means "no update" with no error; a file that fails verification is deleted; nothing is run from a capture run.

use crate::net::Update;
use anyhow::{Context, Result, bail};
use reqwest::Url;
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

/// The stable channel's feed for the workspace's repository, as [`Channel::feed`] builds it: `update.json` of the
/// latest release. `GRAVECORD_UPDATE_FEED` or the `update.feed` storage key replace the channel's feed.
#[cfg(test)]
pub const DEFAULT_FEED: &str =
    "https://api.github.com/repos/MagiqueDeveloper/gravecord-macOS/releases/latest";
/// The renderer checks again every hour on the stable channel (`HOUR` in module 578152).
pub const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// Nightly builds publish more frequently, so check every 10 minutes while idle.
pub const NIGHTLY_CHECK_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// Once an update is already staged on disk, re-check every 3 minutes (ETag `If-None-Match` makes
/// unchanged 304 responses free against GitHub's rate limit) so a newer nightly or hotfix silently
/// replaces the staged installer before the user restarts.
pub const STAGED_CHECK_INTERVAL: Duration = Duration::from_secs(3 * 60);

/// How long the background updater sleeps before checking again.
pub(crate) fn next_check_interval(channel: Channel, has_staged: bool) -> Duration {
    if has_staged {
        STAGED_CHECK_INTERVAL
    } else if channel == Channel::Nightly {
        NIGHTLY_CHECK_INTERVAL
    } else {
        CHECK_INTERVAL
    }
}
/// A release answer larger than this is not read (release notes and assets make it some kilobytes).
const MAX_FEED_BYTES: usize = 1024 * 1024;
/// The last release answer with its ETag, for a conditional request next time.
static LAST_FEED: Mutex<Option<(Url, String, Vec<u8>)>> = Mutex::new(None);
/// A setup file larger than this is refused whatever the feed says.
pub const MAX_SETUP_BYTES: u64 = 1 << 30;
const MAX_REDIRECTS: usize = 5;

/// This build's version: the package's, or the stamped one `cargo xtask package --channel nightly` gave a tester
/// build (`0.0.0-nightly.202611171830`).
pub fn current_version() -> Version {
    let text = option_env!("GRAVECORD_BUILD_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
    Version::parse(text).expect("the build version is a valid version")
}

/// Whether this is a tester build (`cargo xtask package --channel nightly`): it follows the nightly feed by default and
/// always keeps a log file (`crate::logging::start_tester_file`).
pub fn tester_build() -> bool {
    option_env!("GRAVECORD_CHANNEL") == Some("nightly")
}

/// The repository whose releases carry the feeds: `GRAVECORD_UPDATE_REPOSITORY` at build time (testers cannot read a
/// private repository's releases, so a tester build may name a public one), else the workspace's.
pub fn repository() -> &'static str {
    option_env!("GRAVECORD_UPDATE_REPOSITORY").unwrap_or(env!("CARGO_PKG_REPOSITORY"))
}

/// Which builds an install follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// The latest release.
    Stable,
    /// Every tester build: the rolling `nightly` release, replaced on each publish.
    Nightly,
}

impl Channel {
    fn key(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Nightly => "nightly",
        }
    }

    /// The release of this channel in `repository` (`https://github.com/<owner>/<repo>`), asked of GitHub's REST API as
    /// P.T.'s updater does: no file of our own sits in the release. `latest` never resolves to a pre-release, so the
    /// nightly channel names its fixed tag.
    pub fn feed(self, repository: &str) -> String {
        let repository = repository.trim_end_matches('/');
        let api = repository.strip_prefix("https://github.com/").map_or_else(
            || repository.to_owned(),
            |path| format!("https://api.github.com/repos/{path}"),
        );
        match self {
            Self::Stable => format!("{api}/releases/latest"),
            Self::Nightly => format!("{api}/releases/tags/nightly"),
        }
    }
}

/// The channel in force: the `update.channel` storage key, else nightly for a tester build and stable otherwise.
pub fn channel() -> Channel {
    match crate::storage::get("update.channel")
        .and_then(|value| value.as_str().map(str::to_owned))
        .as_deref()
    {
        Some("nightly") => Channel::Nightly,
        Some("stable") => Channel::Stable,
        _ if tester_build() => Channel::Nightly,
        _ => Channel::Stable,
    }
}

/// Switches channel and checks again at once. A download already finished for the other channel is forgotten.
pub fn set_channel(channel: Channel) {
    crate::storage::set("update.channel", serde_json::json!(channel.key()));
    if let Ok(mut ready) = READY.lock() {
        *ready = None;
    }
    if let Some(dir) = crate::storage::data_dir() {
        launch::forget_staged(&dir.join("update"));
    }
    set_state(State::NotAvailable);
    set_status(|status| status.release_notes = None);
    let capture = crate::storage::is_capture_run();
    CHECK_REQUESTS.request_or_recheck(capture, state().allows_check());
}

// ---- versions ----

/// `major.minor.patch` with an optional `-pre.release` part, compared as semantic versions are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    core: [u64; 3],
    pre: Vec<String>,
}

impl Version {
    /// A tester build's version: `x.y.z-nightly.N`.
    pub fn is_nightly(&self) -> bool {
        self.pre.first().is_some_and(|part| part == "nightly")
    }

    /// The `major.minor.patch` core without any pre-release suffix.
    pub fn core_string(&self) -> String {
        format!("{}.{}.{}", self.core[0], self.core[1], self.core[2])
    }

    /// Date `(year, month, day)` from a nightly version's `YYYYMMDD...` timestamp identifier, if present.
    pub fn nightly_stamp_date(&self) -> Option<(i32, u32, u32)> {
        if !self.is_nightly() {
            return None;
        }
        let stamp = self.pre.get(1)?;
        if stamp.len() < 8 || !stamp.as_bytes()[..8].iter().all(u8::is_ascii_digit) {
            return None;
        }
        let year = stamp[0..4].parse().ok()?;
        let month = stamp[4..6].parse().ok()?;
        let day = stamp[6..8].parse().ok()?;
        Some((year, month, day))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        let text = text.strip_prefix('v').unwrap_or(text);
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (text, None),
        };
        let parts: Vec<&str> = core.split('.').collect();
        let [major, minor, patch] = parts.as_slice() else {
            bail!("version {text:?} is not major.minor.patch");
        };
        let number = |part: &str| -> Result<u64> {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                bail!("version {text:?} has a part that is not a number");
            }
            part.parse().context("version number out of range")
        };
        let pre = match pre {
            None => Vec::new(),
            Some(pre) => {
                let identifiers: Vec<String> = pre.split('.').map(str::to_owned).collect();
                if identifiers.iter().any(|part| {
                    part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_alphanumeric())
                }) {
                    bail!("version {text:?} has a bad pre-release part");
                }
                identifiers
            }
        };
        Ok(Self {
            core: [number(major)?, number(minor)?, number(patch)?],
            pre,
        })
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.core[0], self.core[1], self.core[2])?;
        if !self.pre.is_empty() {
            write!(f, "-{}", self.pre.join("."))?;
        }
        Ok(())
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core
            .cmp(&other.core)
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                // A release is newer than any pre-release of the same numbers.
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => compare_pre(&self.pre, &other.pre),
            })
    }
}
impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_pre(left: &[String], right: &[String]) -> Ordering {
    for (a, b) in left.iter().zip(right) {
        let ordering = match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(a), Ok(b)) => a.cmp(&b),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => a.cmp(b),
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    left.len().cmp(&right.len())
}

// ---- policy ----

/// What a feed and its files may be. The app always uses `STRICT`; the loopback form exists for the tests that serve
/// a feed from `127.0.0.1`.
#[derive(Clone, Copy, Debug)]
pub struct Policy {
    allow_loopback_http: bool,
}

impl Policy {
    pub const STRICT: Self = Self {
        allow_loopback_http: false,
    };

    #[cfg(test)]
    pub fn loopback_for_tests() -> Self {
        Self {
            allow_loopback_http: true,
        }
    }

    fn scheme_allowed(self, url: &Url) -> bool {
        match url.scheme() {
            "https" => true,
            "http" => {
                self.allow_loopback_http
                    && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
            }
            _ => false,
        }
    }

    /// Reads the feed address: absolute, allowed scheme, a host, no credentials.
    pub fn feed_url(self, text: &str) -> Result<Url> {
        let url = Url::parse(text.trim()).context("the update feed address is not a URL")?;
        if !self.scheme_allowed(&url) {
            bail!("the update feed must use https");
        }
        if url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
            bail!("the update feed address is not allowed");
        }
        Ok(url)
    }
}

/// Whether `candidate` is the feed's own host, or for a feed on GitHub (the REST API at api.github.com, or github.com)
/// one of GitHub's: release files are served from github.com and redirected to its download hosts.
fn host_allowed(feed_host: &str, candidate: &str) -> bool {
    let (feed_host, candidate) = (
        feed_host.to_ascii_lowercase(),
        candidate.to_ascii_lowercase(),
    );
    let github = feed_host == "github.com" || feed_host == "api.github.com";
    candidate == feed_host
        || (github && (candidate == "github.com" || candidate.ends_with(".githubusercontent.com")))
}

fn redirect_allowed(feed: &Url, target: &Url, policy: Policy) -> bool {
    policy.scheme_allowed(target)
        && target.username().is_empty()
        && match (feed.host_str(), target.host_str()) {
            (Some(feed), Some(target)) => host_allowed(feed, target),
            _ => false,
        }
}

// ---- the feed ----

/// The Windows release asset: the signed setup file.
pub const SETUP_ASSET_WINDOWS: &str = "gravecord-setup.exe";
/// The macOS release asset: the signed app archive (`gravecord.app` inside).
pub const SETUP_ASSET_MACOS: &str = "gravecord-aarch64-macos.zip";
/// A smaller setup that only updates the version it names: `gravecord-update-<version>.exe` (`dc-setup`'s `payload`).
const UPDATE_PREFIX: &str = "gravecord-update-";

/// The release asset this build installs from. A release may list assets for every platform; only this name is taken.
pub fn setup_asset() -> &'static str {
    if cfg!(target_os = "macos") {
        SETUP_ASSET_MACOS
    } else {
        SETUP_ASSET_WINDOWS
    }
}

/// What a release must carry for this copy to update: the Windows setup, or the Linux AppImage with its zsync control
/// file and signed update manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asset {
    Setup,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    AppImage,
}

/// The AppImage's companions in the release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppImageAssets {
    /// The zsync control file: the AppImage's blocks and their checksums.
    pub zsync: Url,
    /// The update manifest signed with the release key (`verify_appimage_manifest`).
    pub manifest: Url,
}

/// Whether `name` is a release's AppImage for this machine (`gravecord-<version>-x86_64.AppImage`).
fn is_appimage_asset(name: &str) -> bool {
    name.starts_with("gravecord-")
        && name.ends_with(&format!("-{}.AppImage", std::env::consts::ARCH))
}

/// An update the feed offers: a GitHub release as the REST API describes it (`GET /repos/{owner}/{repo}/releases/latest`
/// or `/releases/tags/nightly`), reduced to its version and its setup asset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub version: Version,
    /// The asset's file name.
    pub name: String,
    pub url: Url,
    pub size: u64,
    /// The asset's `digest` as GitHub computed it on upload: the whole signed setup file.
    pub sha256: [u8; 32],
    pub prerelease: bool,
    /// For an AppImage, its control file and signed manifest.
    pub appimage: Option<AppImageAssets>,
    /// The smaller setups the release has for some earlier versions.
    pub updates: Vec<SmallUpdate>,
    /// The release's markdown body from the GitHub API answer, if present.
    pub body: Option<String>,
}

/// Whether a GitHub asset name is this platform's update package. Exact match first; on macOS a versioned archive
/// whose name ends with `-aarch64-macos.zip` is also accepted so older release layouts still update.
fn asset_matches(name: Option<&str>) -> bool {
    let Some(name) = name else {
        return false;
    };
    if name == setup_asset() {
        return true;
    }
    cfg!(target_os = "macos") && name.ends_with("-aarch64-macos.zip")
}

/// A setup that updates only one version, as the release lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmallUpdate {
    pub from: Version,
    pub name: String,
    pub url: Url,
    pub size: u64,
    pub sha256: [u8; 32],
}

fn decode_hash(text: &str) -> Result<[u8; 32]> {
    let text = text.trim();
    if text.len() != 64 || !text.is_ascii() {
        bail!("the feed's sha256 is not 64 hex digits");
    }
    let mut out = [0u8; 32];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)
            .context("the feed's sha256 is not hex")?;
    }
    Ok(out)
}

impl Manifest {
    /// Parses a release. `feed` is where it came from: a relative address resolves against it, and the setup file must
    /// be on the feed's host (GitHub's file host for the API). The version is the tag (`v0.2.0`), or the release's name
    /// for the rolling `nightly` tag. A draft is refused; nothing here is trusted beyond choosing what to download: the
    /// file is checked against its digest and then against the signature it carries (`verify_signed`).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn parse(bytes: &[u8], feed: &Url, policy: Policy) -> Result<Self> {
        Self::parse_for(bytes, feed, policy, Asset::Setup)
    }

    /// [`Self::parse`] for the asset this copy updates from. An AppImage release must also carry the AppImage's
    /// `.zsync` and `.manifest`, under the same rules as the file.
    pub fn parse_for(bytes: &[u8], feed: &Url, policy: Policy, kind: Asset) -> Result<Self> {
        let raw: serde_json::Value =
            serde_json::from_slice(bytes).context("the release answer is not valid")?;
        if !raw.is_object() {
            bail!("the release answer is not an object");
        }
        if raw["draft"].as_bool() == Some(true) {
            bail!("the release is a draft");
        }
        let prerelease = raw["prerelease"].as_bool().unwrap_or(false);
        let body = raw["body"].as_str().map(str::to_owned);
        let version = raw["tag_name"]
            .as_str()
            .and_then(|tag| Version::parse(tag).ok())
            .or_else(|| {
                raw["name"]
                    .as_str()
                    .and_then(|name| Version::parse(name).ok())
            })
            .context("the release names no version")?;
        let assets = || raw["assets"].as_array().into_iter().flatten();
        let named = |name: &str| assets().find(|asset| asset["name"].as_str() == Some(name));
        let asset = match kind {
            Asset::Setup => assets()
                .find(|asset| asset_matches(asset["name"].as_str()))
                .context("the release has no setup file")?,
            Asset::AppImage => assets()
                .find(|asset| asset["name"].as_str().is_some_and(is_appimage_asset))
                .context("the release has no AppImage")?,
        };
        let name = asset["name"].as_str().unwrap_or_default().to_owned();
        let measure = |asset: &serde_json::Value| -> Result<(u64, [u8; 32])> {
            let size = asset
                .get("size")
                .and_then(serde_json::Value::as_u64)
                .context("the setup file has no size")?;
            if size == 0 || size > MAX_SETUP_BYTES {
                bail!("the setup file's size is out of range");
            }
            let sha256 = decode_hash(
                asset
                    .get("digest")
                    .and_then(serde_json::Value::as_str)
                    .context("the setup file has no digest")?
                    .strip_prefix("sha256:")
                    .context("the setup file's digest is not SHA-256")?,
            )?;
            Ok((size, sha256))
        };
        let (size, sha256) = measure(asset)?;
        let address = |asset: &serde_json::Value| -> Result<Url> {
            let url = feed
                .join(
                    asset
                        .get("browser_download_url")
                        .and_then(serde_json::Value::as_str)
                        .context("the setup file has no browser_download_url")?
                        .trim(),
                )
                .context("the setup address is not a URL")?;
            if !policy.scheme_allowed(&url) {
                bail!("the setup file must be fetched over https");
            }
            if !url.username().is_empty() || url.password().is_some() {
                bail!("the setup address is not allowed");
            }
            let feed_host = feed.host_str().unwrap_or_default().to_ascii_lowercase();
            let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
            let on_feed =
                host == feed_host && url.port_or_known_default() == feed.port_or_known_default();
            let on_github = feed_host == "api.github.com" && host == "github.com";
            if !(on_feed || on_github) {
                bail!("the setup file is not on the feed's host");
            }
            Ok(url)
        };
        let url = address(asset)?;
        let appimage = match kind {
            Asset::Setup => None,
            Asset::AppImage => {
                let companion = |suffix: &str| -> Result<Url> {
                    address(
                        named(&format!("{name}{suffix}"))
                            .with_context(|| format!("the release has no {name}{suffix}"))?,
                    )
                };
                Some(AppImageAssets {
                    zsync: companion(".zsync")?,
                    manifest: companion(".manifest")?,
                })
            }
        };
        // One that does not parse is left out: the whole setup is there.
        let update = |asset: &serde_json::Value| -> Option<SmallUpdate> {
            let name = asset["name"].as_str()?;
            let from = name.strip_prefix(UPDATE_PREFIX)?.strip_suffix(".exe")?;
            let (size, sha256) = measure(asset).ok()?;
            Some(SmallUpdate {
                from: Version::parse(from).ok()?,
                name: name.to_owned(),
                url: address(asset).ok()?,
                size,
                sha256,
            })
        };
        let updates = match kind {
            Asset::Setup => assets().filter_map(update).collect(),
            Asset::AppImage => Vec::new(),
        };
        Ok(Self {
            version,
            name,
            url,
            size,
            sha256,
            prerelease,
            appimage,
            updates,
            body,
        })
    }

    /// This release with the small update for `current` as its setup, when it has one.
    fn small_update(&self, current: &Version) -> Option<Self> {
        let update = self.updates.iter().find(|update| &update.from == current)?;
        Some(Self {
            name: update.name.clone(),
            url: update.url.clone(),
            size: update.size,
            sha256: update.sha256,
            updates: Vec::new(),
            ..self.clone()
        })
    }
}

/// The outcome of one feed check.
#[derive(Debug, PartialEq, Eq)]
pub enum Check {
    /// No feed (404), or nothing newer than this build: a normal outcome, never an error.
    NoUpdate,
    Available(Box<Manifest>),
}

/// Whether the feed's version is an update for `current`. An equal or older one (a downgrade) is refused.
pub fn is_update(current: &Version, offered: &Version) -> bool {
    offered > current
}

/// What a channel accepts: a newer version, or after a channel switch any other version, since a nightly
/// (`0.0.0-nightly.N`) sorts below the stable release it leads to and the stable feed's build must still replace it.
pub fn is_offer(current: &Version, offered: &Version, channel: Channel) -> bool {
    let running_nightly = current.is_nightly();
    let switching = running_nightly != (channel == Channel::Nightly);
    if switching {
        offered != current
    } else {
        is_update(current, offered)
    }
}

fn build_client(feed: &Url, policy: Policy) -> Result<reqwest::Client> {
    let feed = feed.clone();
    // The plain client (`dc_http::plain`): a browser user agent and nothing of the Discord identity, no referer.
    // Tune HTTP/2 flow-control windows and pool size for large release downloads over high-RTT / lossy routes.
    dc_http::plain::builder()
        .https_only(!policy.allow_loopback_http)
        .http2_adaptive_window(true)
        .http2_initial_stream_window_size(Some(2 * 1024 * 1024))
        .http2_initial_connection_window_size(Some(4 * 1024 * 1024))
        .pool_max_idle_per_host(6)
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if redirect_allowed(&feed, attempt.url(), policy) {
                attempt.follow()
            } else {
                attempt.error("redirect to another host refused")
            }
        }))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(READ_TIMEOUT)
        .build()
        .context("could not build the update client")
}

/// How long a download may go without a byte.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// The same for the feed, a few dozen KB that is asked for again when it stalls.
const FEED_STALL: Duration = Duration::from_secs(10);
const FEED_TRIES: usize = 3;

/// Reads the body, giving up when nothing arrives for `stall`.
async fn read_limited(
    mut response: reqwest::Response,
    limit: usize,
    stall: Duration,
) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = tokio::time::timeout(stall, response.chunk()).await?? {
        if body.len() + chunk.len() > limit {
            bail!("the update feed is too large");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Fetches the feed. 404 and 410 are "no update"; any other failure is an error the caller only logs.
#[cfg(test)]
pub async fn check(
    client: &reqwest::Client,
    feed: &Url,
    policy: Policy,
    current: &Version,
) -> Result<Check> {
    check_offer(client, feed, policy, Asset::Setup, &|offered| {
        is_update(current, offered)
    })
    .await
}

/// Fetches and parses the feed's release manifest. 404 and 410 return `Ok(None)`.
async fn fetch_release(
    client: &reqwest::Client,
    feed: &Url,
    policy: Policy,
    kind: Asset,
) -> Result<Option<Manifest>> {
    fetch_release_within(client, feed, policy, kind, FEED_STALL).await
}

/// [`fetch_release`] with its own limit on silence. An answer that stalls or breaks off is asked for again, on a new
/// connection: the pool would hand out the dead one. A server that cannot be reached at all is not retried, so a
/// start without internet does not wait.
async fn fetch_release_within(
    client: &reqwest::Client,
    feed: &Url,
    policy: Policy,
    kind: Asset,
    stall: Duration,
) -> Result<Option<Manifest>> {
    let mut client = client.clone();
    let mut attempt = 0;
    let body = loop {
        match fetch_feed(&client, feed, stall).await {
            Ok(body) => break body,
            Err(error) if attempt + 1 < FEED_TRIES && broke_off(&error) => {
                attempt += 1;
                tracing::debug!(error = %format!("{error:#}"), attempt, "the update feed broke off");
                wait_to_retry(attempt).await;
                client = build_client(feed, policy)?;
            }
            Err(error) => return Err(error),
        }
    };
    body.map(|body| Manifest::parse_for(&body, feed, policy, kind))
        .transpose()
}

/// Whether the connection was made and then failed.
fn broke_off(error: &anyhow::Error) -> bool {
    error.is::<tokio::time::error::Elapsed>()
        || error
            .downcast_ref::<reqwest::Error>()
            .is_some_and(|error| !(error.is_connect() || error.is_redirect() || error.is_builder()))
}

/// A failed check for Settings: a network failure in plain words, anything else as it is.
fn failure_in_words(error: &anyhow::Error) -> String {
    let request = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<reqwest::Error>());
    let stalled = error
        .chain()
        .any(|cause| cause.is::<tokio::time::error::Elapsed>());
    match request {
        Some(error) if error.is_connect() => "the update server could not be reached".to_owned(),
        Some(error) if error.is_timeout() => "the update server took too long to answer".to_owned(),
        Some(error) if error.is_body() || error.is_decode() || error.is_request() => {
            "the connection to the update server broke off".to_owned()
        }
        None if stalled => "the update server took too long to answer".to_owned(),
        _ => format!("{error:#}"),
    }
}

/// The feed's body, from the last answer when it did not change. 404 and 410 return `Ok(None)`.
async fn fetch_feed(
    client: &reqwest::Client,
    feed: &Url,
    stall: Duration,
) -> Result<Option<Vec<u8>>> {
    // GitHub answers an unchanged release with 304, which does not count against the 60 requests an hour an address
    // may make without signing in.
    let cached = LAST_FEED
        .lock()
        .ok()
        .and_then(|last| last.clone())
        .filter(|(url, _, _)| url == feed);
    let mut request = client
        .get(feed.clone())
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some((_, etag, _)) = &cached {
        request = request.header("If-None-Match", etag.as_str());
    }
    let response = tokio::time::timeout(stall, request.send()).await??;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::GONE {
        return Ok(None);
    }
    let body = if status == reqwest::StatusCode::NOT_MODIFIED
        && let Some((_, _, body)) = cached
    {
        body
    } else {
        if !status.is_success() {
            bail!("the update feed answered {status}");
        }
        let etag = response
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = read_limited(response, MAX_FEED_BYTES, stall).await?;
        if let (Some(etag), Ok(mut last)) = (etag, LAST_FEED.lock()) {
            *last = Some((feed.clone(), etag, body.clone()));
        }
        body
    };
    Ok(Some(body))
}

/// [`check`] with the channel's own rule for what counts as an offer ([`is_offer`]).
pub async fn check_offer(
    client: &reqwest::Client,
    feed: &Url,
    policy: Policy,
    kind: Asset,
    accept: &(dyn Fn(&Version) -> bool + Sync),
) -> Result<Check> {
    let Some(manifest) = fetch_release(client, feed, policy, kind).await? else {
        return Ok(Check::NoUpdate);
    };
    Ok(if accept(&manifest.version) {
        Check::Available(Box::new(manifest))
    } else {
        Check::NoUpdate
    })
}

// ---- the file ----

/// Checks size and SHA-256 of a file against the feed.
pub fn verify_file(path: &Path, size: u64, sha256: &[u8; 32]) -> Result<()> {
    let mut file = std::fs::File::open(path).context("could not open the downloaded file")?;
    if file.metadata()?.len() != size {
        bail!("the downloaded file has the wrong size");
    }
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    if hasher.finalize().as_slice() != sha256 {
        bail!("the downloaded file does not match the feed's SHA-256");
    }
    Ok(())
}

fn package_extension() -> &'static str {
    if cfg!(target_os = "macos") {
        "zip"
    } else {
        "exe"
    }
}

fn final_name(version: &Version) -> String {
    if cfg!(target_os = "macos") {
        format!("gravecord-aarch64-macos-{version}.zip")
    } else {
        format!("gravecord-setup-{version}.exe")
    }
}

/// Where the bytes of `done` are kept while it downloads.
fn partial_name(done: &Path) -> PathBuf {
    done.with_extension(format!("{}.part", package_extension()))
}

/// Downloads the setup file into `dir`, verified. A file left by an earlier run is reused when it verifies. An
/// interrupted download is kept as `<name>.part` and resumed with a range request; when the server does not honour it,
/// or the finished file fails verification, the partial file is deleted and (for the first) started again.
pub async fn download(
    client: &reqwest::Client,
    manifest: &Manifest,
    dir: &Path,
    progress: &dyn Fn(u64, u64),
) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let done = dir.join(final_name(&manifest.version));
    if done.exists() {
        if verify_file(&done, manifest.size, &manifest.sha256).is_ok() {
            return Ok(done);
        }
        let _ = std::fs::remove_file(&done);
    }
    let part = partial_name(&done);
    for attempt in 0..2 {
        match fetch_into(client, manifest, &part, progress).await {
            Ok(()) => break,
            Err(Fetch::Restart) if attempt == 0 => {
                let _ = std::fs::remove_file(&part);
            }
            Err(Fetch::Restart) => {
                let _ = std::fs::remove_file(&part);
                bail!("the server would not serve the setup file");
            }
            Err(Fetch::Failed(error)) => return Err(error),
        }
    }
    if let Err(error) = verify_file(&part, manifest.size, &manifest.sha256) {
        let _ = std::fs::remove_file(&part);
        return Err(error);
    }
    std::fs::rename(&part, &done).context("could not finish the downloaded file")?;
    Ok(done)
}

enum Fetch {
    /// The partial file cannot be continued: delete it and ask again from the start.
    Restart,
    /// A network or file failure. A partial file stays for the next try.
    Failed(anyhow::Error),
}
impl From<anyhow::Error> for Fetch {
    fn from(error: anyhow::Error) -> Self {
        Self::Failed(error)
    }
}
impl From<reqwest::Error> for Fetch {
    fn from(error: reqwest::Error) -> Self {
        Self::Failed(error.into())
    }
}
impl From<std::io::Error> for Fetch {
    fn from(error: std::io::Error) -> Self {
        Self::Failed(error.into())
    }
}

/// Buffered disk write size for setup downloads (reduces raw Windows `WriteFile` syscalls and AV scan stalls).
const WRITE_BUFFER_BYTES: usize = 512 * 1024;
/// Parallel HTTP `Range` download tuning: 4 concurrent 2 MiB chunks in a bounded sliding window (<= 8 MiB RAM)
/// appended linearly to `.exe.part` so interrupted downloads remain cleanly resumable.
const PARALLEL_STREAMS: usize = 4;
const PARALLEL_CHUNK_BYTES: u64 = 2 * 1024 * 1024;
const PARALLEL_MIN_BYTES: u64 = 4 * 1024 * 1024;
const CHUNK_RETRIES: usize = 3;

async fn fetch_into(
    client: &reqwest::Client,
    manifest: &Manifest,
    part: &Path,
    progress: &dyn Fn(u64, u64),
) -> Result<(), Fetch> {
    let have = std::fs::metadata(part).map_or(0, |meta| meta.len());
    if have > manifest.size {
        return Err(Fetch::Restart);
    }
    if have == manifest.size {
        // A complete partial file: nothing to fetch, the caller verifies it.
        return Ok(());
    }
    if manifest.size - have >= PARALLEL_MIN_BYTES {
        return fetch_parallel(client, manifest, part, have, progress).await;
    }
    fetch_single(client, manifest, part, have, progress).await
}

async fn fetch_single(
    client: &reqwest::Client,
    manifest: &Manifest,
    part: &Path,
    have: u64,
    progress: &dyn Fn(u64, u64),
) -> Result<(), Fetch> {
    let mut request = client.get(manifest.url.clone());
    if have > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={have}-"));
    }
    let response = request.send().await?;
    let status = response.status();
    if have > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT {
        let starts_here = response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with(&format!("bytes {have}-")));
        if !starts_here {
            return Err(Fetch::Restart);
        }
        let file = std::fs::OpenOptions::new().append(true).open(part)?;
        return stream(response, file, manifest, have, part, progress).await;
    }
    if status == reqwest::StatusCode::OK {
        // Everything is coming (no range asked, or the server ignored it): take it from the start.
        let file = std::fs::File::create(part)?;
        return stream(response, file, manifest, 0, part, progress).await;
    }
    if have > 0 {
        // 416 or anything else to a range request: the partial file cannot be continued.
        return Err(Fetch::Restart);
    }
    Err(Fetch::Failed(anyhow::anyhow!(
        "the setup file answered {status}"
    )))
}

fn content_range_matches(response: &reqwest::Response, start: u64, end: u64, total: u64) -> bool {
    response
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == format!("bytes {start}-{end}/{total}"))
}

async fn read_range_body(
    mut response: reqwest::Response,
    expected_len: usize,
    total_size: u64,
    live_bytes: &std::sync::atomic::AtomicU64,
    progress: &dyn Fn(u64, u64),
) -> Result<Vec<u8>, anyhow::Error> {
    let mut buf = Vec::with_capacity(expected_len);
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if buf.len() + chunk.len() > expected_len {
                    live_bytes.fetch_sub(buf.len() as u64, AtomicOrdering::Relaxed);
                    anyhow::bail!("range chunk exceeded requested size");
                }
                buf.extend_from_slice(&chunk);
                let done = live_bytes
                    .fetch_add(chunk.len() as u64, AtomicOrdering::Relaxed)
                    + chunk.len() as u64;
                progress(done.min(total_size), total_size);
            }
            Ok(None) => break,
            Err(error) => {
                live_bytes.fetch_sub(buf.len() as u64, AtomicOrdering::Relaxed);
                return Err(error.into());
            }
        }
    }
    if buf.len() != expected_len {
        live_bytes.fetch_sub(buf.len() as u64, AtomicOrdering::Relaxed);
        anyhow::bail!(
            "range chunk truncated: got {} of {expected_len} bytes",
            buf.len()
        );
    }
    Ok(buf)
}

/// Asks for bytes `start..=end` of the setup file, again a little later when the connection or the server fails.
async fn ask_range(client: &reqwest::Client, url: &Url, start: u64, end: u64) -> Result<reqwest::Response> {
    let mut failure = anyhow::anyhow!("could not connect to download the setup file");
    for attempt in 0..CHUNK_RETRIES {
        wait_to_retry(attempt).await;
        let asked = client
            .get(url.clone())
            .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
            .send()
            .await;
        failure = match asked {
            Ok(response)
                if response.status().is_server_error()
                    || response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS =>
            {
                anyhow::anyhow!("the setup file answered {}", response.status())
            }
            Ok(response) => return Ok(response),
            Err(error) => error.into(),
        };
    }
    Err(failure)
}

/// A second before the first retry, one more before each after it.
async fn wait_to_retry(attempt: usize) {
    if attempt > 0 {
        tokio::time::sleep(Duration::from_secs(attempt as u64)).await;
    }
}

struct RangeFetch<'a> {
    client: &'a reqwest::Client,
    url: &'a Url,
    total_size: u64,
    live_bytes: &'a std::sync::atomic::AtomicU64,
    progress: &'a dyn Fn(u64, u64),
}

async fn fetch_range_chunk(
    ctx: &RangeFetch<'_>,
    idx: usize,
    start: u64,
    end: u64,
    initial_response: Option<reqwest::Response>,
) -> Result<(usize, Vec<u8>), Fetch> {
    let expected_len = (end - start + 1) as usize;
    let mut initial = initial_response;
    let mut failure = anyhow::anyhow!("failed to download setup chunk");
    for attempt in 0..CHUNK_RETRIES {
        wait_to_retry(attempt).await;
        let response = match initial.take() {
            Some(response) => response,
            None => ask_range(ctx.client, ctx.url, start, end).await?,
        };
        match response.status() {
            reqwest::StatusCode::PARTIAL_CONTENT => {}
            reqwest::StatusCode::RANGE_NOT_SATISFIABLE => return Err(Fetch::Restart),
            status => {
                return Err(Fetch::Failed(anyhow::anyhow!(
                    "the setup file answered {status}"
                )));
            }
        }
        if !content_range_matches(&response, start, end, ctx.total_size) {
            return Err(Fetch::Restart);
        }
        match read_range_body(
            response,
            expected_len,
            ctx.total_size,
            ctx.live_bytes,
            ctx.progress,
        )
        .await
        {
            Ok(buf) => return Ok((idx, buf)),
            Err(error) => failure = error,
        }
    }
    Err(Fetch::Failed(failure))
}

async fn fetch_parallel(
    client: &reqwest::Client,
    manifest: &Manifest,
    part: &Path,
    have: u64,
    progress: &dyn Fn(u64, u64),
) -> Result<(), Fetch> {
    use futures_util::stream::{FuturesUnordered, StreamExt};
    use std::collections::BTreeMap;
    use std::sync::atomic::AtomicU64;

    let mut ranges: Vec<(u64, u64)> = Vec::new();
    let mut offset = have;
    while offset < manifest.size {
        let end = (offset + PARALLEL_CHUNK_BYTES - 1).min(manifest.size - 1);
        ranges.push((offset, end));
        offset = end + 1;
    }
    let (first_start, first_end) = ranges[0];
    let first_resp = ask_range(client, &manifest.url, first_start, first_end).await?;
    let status = first_resp.status();
    if status == reqwest::StatusCode::OK {
        // Server ignored Range: stream the already-open 200 response from byte 0 with zero wasted requests.
        let file = std::fs::File::create(part)?;
        return stream(first_resp, file, manifest, 0, part, progress).await;
    }
    if status != reqwest::StatusCode::PARTIAL_CONTENT {
        if have > 0 || status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            return Err(Fetch::Restart);
        }
        return Err(Fetch::Failed(anyhow::anyhow!(
            "the setup file answered {status}"
        )));
    }
    if !content_range_matches(&first_resp, first_start, first_end, manifest.size) {
        return Err(Fetch::Restart);
    }

    let file = if have > 0 {
        std::fs::OpenOptions::new().append(true).open(part)?
    } else {
        std::fs::File::create(part)?
    };
    let mut writer = std::io::BufWriter::with_capacity(WRITE_BUFFER_BYTES, file);
    let live_bytes = AtomicU64::new(have);
    progress(have, manifest.size);
    let ctx = RangeFetch {
        client,
        url: &manifest.url,
        total_size: manifest.size,
        live_bytes: &live_bytes,
        progress,
    };

    let total_chunks = ranges.len();
    let mut in_flight = FuturesUnordered::new();
    in_flight.push(fetch_range_chunk(
        &ctx,
        0,
        first_start,
        first_end,
        Some(first_resp),
    ));
    let mut next_spawn = 1usize;
    while next_spawn < total_chunks && next_spawn < PARALLEL_STREAMS {
        let (start, end) = ranges[next_spawn];
        in_flight.push(fetch_range_chunk(&ctx, next_spawn, start, end, None));
        next_spawn += 1;
    }

    let mut next_write = 0usize;
    let mut ready: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    while let Some(outcome) = in_flight.next().await {
        let (idx, buf) = match outcome {
            Ok(pair) => pair,
            Err(err) => {
                // Flush every already-contiguous chunk so the next run resumes cleanly from disk.
                let _ = writer.flush();
                return Err(err);
            }
        };
        ready.insert(idx, buf);
        while let Some(data) = ready.remove(&next_write) {
            if let Err(error) = writer.write_all(&data) {
                let _ = writer.flush();
                return Err(error.into());
            }
            next_write += 1;
        }
        while next_spawn < total_chunks
            && next_spawn < next_write + PARALLEL_STREAMS
            && in_flight.len() < PARALLEL_STREAMS
        {
            let (start, end) = ranges[next_spawn];
            in_flight.push(fetch_range_chunk(&ctx, next_spawn, start, end, None));
            next_spawn += 1;
        }
    }
    writer.flush()?;
    progress(manifest.size, manifest.size);
    Ok(())
}

async fn stream(
    mut response: reqwest::Response,
    file: std::fs::File,
    manifest: &Manifest,
    mut have: u64,
    part: &Path,
    progress: &dyn Fn(u64, u64),
) -> Result<(), Fetch> {
    let mut writer = std::io::BufWriter::with_capacity(WRITE_BUFFER_BYTES, file);
    progress(have, manifest.size);
    loop {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(error) => {
                let _ = writer.flush();
                return Err(error.into());
            }
        };
        have += chunk.len() as u64;
        if have > manifest.size {
            drop(writer);
            let _ = std::fs::remove_file(part);
            return Err(Fetch::Failed(anyhow::anyhow!(
                "the setup file is larger than the feed says"
            )));
        }
        if let Err(error) = writer.write_all(&chunk) {
            let _ = writer.flush();
            return Err(error.into());
        }
        progress(have, manifest.size);
    }
    writer.flush()?;
    Ok(())
}

/// Guards active macOS `apply-*` staging directories against background `sweep()` cleanup.
#[cfg(target_os = "macos")]
static APPLYING_MACOS: AtomicBool = AtomicBool::new(false);

/// Removes everything in `dir` except `keep` (a finished file and its partial one) and the notes the launch reads
/// (`launch::is_note`), plus stale `apply-*` staging directories left behind by failed macOS updates.
fn sweep(dir: &Path, keep: &[PathBuf]) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    #[cfg(target_os = "macos")]
    let sweep_apply = !APPLYING_MACOS.load(AtomicOrdering::Acquire);
    #[cfg(not(target_os = "macos"))]
    let sweep_apply = true;
    for entry in entries.flatten() {
        let path = entry.path();
        if keep.contains(&path) || launch::is_note(&path) {
            continue;
        }
        if path.is_file() {
            let _ = std::fs::remove_file(&path);
        } else if sweep_apply
            && path.is_dir()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("apply-"))
        {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

// ---- applying ----

/// A verified setup file waiting to be run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ready {
    pub manifest: Manifest,
    pub path: PathBuf,
}

/// The installer's arguments for a silent update in place that starts the app again (`docs/installer.md`).
pub fn setup_args(install_dir: &Path) -> Vec<OsString> {
    vec![
        "--silent".into(),
        "--launch".into(),
        "--dir".into(),
        install_dir.as_os_str().to_owned(),
    ]
}

/// Runs the verified Windows setup, after checking it once more. Refused in a capture run. `run` starts the process;
/// the tests give it a recorder so nothing is ever executed. macOS installs go through [`quit_and_install`] instead.
pub fn apply_with(
    ready: &Ready,
    install_dir: &Path,
    capture: bool,
    run: impl FnOnce(&Path, &[OsString]) -> std::io::Result<()>,
) -> Result<()> {
    if capture {
        bail!("updates are never applied from a capture run");
    }
    verify_file(&ready.path, ready.manifest.size, &ready.manifest.sha256)?;
    run(&ready.path, &setup_args(install_dir)).context("could not start the setup file")
}

/// What the setup's window does while it installs.
#[derive(Clone, Copy, Debug, Default)]
struct SetupWindow {
    /// Not shown: the app was started minimized.
    hidden: bool,
    /// Shown without taking the focus.
    inactive: bool,
    /// The app's window is in use: it is closed only once the files are ready to be swapped in.
    app_in_use: bool,
}

#[cfg(windows)]
fn spawn_detached_launch(
    path: &Path,
    args: &[OsString],
    window: SetupWindow,
) -> std::io::Result<()> {
    detached_launch(path, args, window).spawn().map(drop)
}

#[cfg(windows)]
fn detached_launch(path: &Path, args: &[OsString], window: SetupWindow) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let flag = |on: bool| if on { "1" } else { "0" };
    let mut command = std::process::Command::new(path);
    command
        .args(args)
        .env("GRAVECORD_SETUP_SPLASH", flag(!window.hidden))
        .env("GRAVECORD_SETUP_INACTIVE", flag(window.inactive))
        .env("GRAVECORD_SETUP_APP_IN_USE", flag(window.app_in_use))
        .creation_flags(
            CREATE_NEW_PROCESS_GROUP
                | DETACHED_PROCESS
                | CREATE_NO_WINDOW
                | crate::power::START_PRIORITY,
        );
    command
}

#[cfg(not(windows))]
fn spawn_detached_launch(path: &Path, args: &[OsString], _: SetupWindow) -> std::io::Result<()> {
    std::process::Command::new(path)
        .args(args)
        .spawn()
        .map(drop)
}

/// Shell-escapes a path for `/bin/sh` so spaces and quotes in install locations stay literal.
#[cfg(target_os = "macos")]
fn sh_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\"'\"'"))
}

/// Moves a staged `.app` bundle into place, falling back to `ditto` when `from` and `to` live on different volumes
/// (`EXDEV`).
#[cfg(target_os = "macos")]
fn move_bundle(from: &Path, to: &Path) -> Result<()> {
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {
            let status = std::process::Command::new("/usr/bin/ditto")
                .arg(from)
                .arg(to)
                .status()
                .context("could not start ditto to copy the new app bundle")?;
            if !status.success() {
                let _ = std::fs::remove_dir_all(to);
                bail!("ditto could not copy the new app bundle ({status})");
            }
            let _ = std::fs::remove_dir_all(from);
            Ok(())
        }
        Err(error) => Err(error).context("could not stage the new app bundle"),
    }
}

/// Extracts the signed macOS zip (body only), stages the new `.app`, and starts a helper that swaps it after this
/// process exits and opens the updated app.
#[cfg(target_os = "macos")]
fn apply_macos(ready: &Ready, install_app: &Path) -> Result<()> {
    struct ApplyingGuard;
    impl Drop for ApplyingGuard {
        fn drop(&mut self) {
            APPLYING_MACOS.store(false, AtomicOrdering::Release);
        }
    }
    APPLYING_MACOS.store(true, AtomicOrdering::Release);
    let _guard = ApplyingGuard;

    let file = std::fs::read(&ready.path).context("could not read the downloaded update")?;
    let (body, _, _) =
        dc_release::split_signed(&file).context("the update carries no signed update manifest")?;
    let staging = crate::storage::data_dir()
        .context("no data folder")?
        .join("update")
        .join(format!("apply-{}", ready.manifest.version));
    let staged = install_app.with_extension("app.gc-new");
    let backup = install_app.with_extension("app.gc-old");
    let mut staged_touched = false;

    let result = (|| -> Result<()> {
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging)?;
        let zip_path = staging.join("package.zip");
        std::fs::write(&zip_path, body).context("could not write the update archive")?;
        let extract = staging.join("extract");
        std::fs::create_dir_all(&extract)?;
        let status = std::process::Command::new("/usr/bin/ditto")
            .args(["-x", "-k"])
            .arg(&zip_path)
            .arg(&extract)
            .status()
            .context("could not start ditto to extract the update")?;
        if !status.success() {
            bail!("ditto could not extract the update ({status})");
        }
        let new_app =
            find_app_bundle(&extract).context("the update archive has no gravecord.app")?;
        let _ = std::fs::remove_dir_all(&staged);
        staged_touched = true;
        // Move onto the install volume so the later swap is a rename, not a copy.
        move_bundle(&new_app, &staged)?;
        let pid = std::process::id();
        let script = format!(
            "while /bin/kill -0 {pid} 2>/dev/null; do /bin/sleep 0.2; done\n\
             /bin/rm -rf {backup}\n\
             if ! /bin/mv {install} {backup}; then /bin/rm -rf {staged} {staging}; exit 1; fi\n\
             if ! /bin/mv {staged} {install}; then /bin/mv {backup} {install}; /bin/rm -rf {staged} {staging}; exit 1; fi\n\
             /usr/bin/open {install}\n\
             /bin/rm -rf {backup}\n\
             /bin/rm -rf {staging}\n",
            backup = sh_quote(&backup),
            install = sh_quote(install_app),
            staged = sh_quote(&staged),
            staging = sh_quote(&staging),
        );
        std::process::Command::new("/bin/sh")
            .args(["-c", &script])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .context("could not start the macOS update helper")?;
        Ok(())
    })();

    if result.is_err() {
        if staged_touched {
            let _ = std::fs::remove_dir_all(&staged);
        }
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

#[cfg(target_os = "macos")]
fn find_app_bundle(root: &Path) -> Option<PathBuf> {
    let preferred = root.join("gravecord.app");
    if preferred.is_dir() {
        return Some(preferred);
    }
    let entries = std::fs::read_dir(root).ok()?;
    entries.flatten().find_map(|entry| {
        let path = entry.path();
        (path.extension().is_some_and(|ext| ext == "app") && path.is_dir()).then_some(path)
    })
}

#[cfg(not(target_os = "macos"))]
fn apply_macos(_ready: &Ready, _install_app: &Path) -> Result<()> {
    bail!("macOS updates are not supported in this build")
}

/// Tells a setup that waits for it that this copy's window is on screen (`dc_release::app_drawn_event_name`).
#[cfg(windows)]
pub fn tell_setup_drawn() {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent};
    use windows::core::HSTRING;
    let Some(install_dir) = std::env::current_exe()
        .ok()
        .as_deref()
        .and_then(installed_dir)
    else {
        return;
    };
    let canonical = install_dir.canonicalize().unwrap_or(install_dir);
    let name = HSTRING::from(dc_release::app_drawn_event_name(&canonical));
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, &name) {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
        }
    }
}

#[cfg(not(windows))]
pub fn tell_setup_drawn() {}

/// Checks whether `gravecord-setup` is already installing into the current executable's folder.
/// If so, brings its live progress splash to the foreground and returns `true` so this second launch
/// does not fight the installer for file locks or get silently closed mid-update.
pub fn wake_running_setup_for_current_exe() -> bool {
    if crate::storage::is_capture_run() {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(install_dir) = installed_dir(&exe) else {
        return false;
    };
    wake_running_setup(&install_dir)
}

#[cfg(windows)]
pub fn wake_running_setup(install_dir: &Path) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        EVENT_MODIFY_STATE, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE, SetEvent,
    };
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    use windows::core::HSTRING;

    let canonical = install_dir
        .canonicalize()
        .unwrap_or_else(|_| install_dir.to_path_buf());
    let (active_name, show_name) = dc_release::setup_event_names(&canonical);
    let active_h = unsafe {
        OpenEventW(
            SYNCHRONIZATION_SYNCHRONIZE,
            false,
            &HSTRING::from(active_name.as_str()),
        )
    };
    let Ok(handle) = active_h else {
        return false;
    };
    unsafe {
        let _ = CloseHandle(handle);
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        if let Ok(show) = OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(show_name.as_str()))
        {
            let _ = SetEvent(show);
            let _ = CloseHandle(show);
        }
    }
    // Re-check briefly in case the installer exited right as we probed; never exit into nothing.
    std::thread::sleep(Duration::from_millis(120));
    match unsafe {
        OpenEventW(
            SYNCHRONIZATION_SYNCHRONIZE,
            false,
            &HSTRING::from(active_name.as_str()),
        )
    } {
        Ok(still) => {
            unsafe {
                let _ = CloseHandle(still);
            }
            true
        }
        Err(_) => false,
    }
}

#[cfg(not(windows))]
pub fn wake_running_setup(_install_dir: &Path) -> bool {
    false
}

/// Where updates replace files. On Windows: the install folder holding `install.manifest` beside the exe. On macOS:
/// the `gravecord.app` bundle that contains `Contents/Resources/install.manifest`. Portable folders and development
/// builds never match.
pub fn installed_dir(exe: &Path) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        let macos_dir = exe.parent()?;
        let contents = macos_dir.parent()?;
        let app = contents.parent()?;
        let is_app = app.extension().is_some_and(|ext| ext == "app");
        let manifest = contents.join("Resources").join("install.manifest");
        (is_app && manifest.is_file()).then(|| app.to_owned())
    } else {
        let dir = exe.parent()?;
        dir.join("install.manifest")
            .is_file()
            .then(|| dir.to_owned())
    }
}

// ---- state shared with the window ----

/// What the title bar button shows. `NotAvailable` also covers checking and errors: the official client shows
/// nothing for them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    NotAvailable,
    /// `UPDATE_AVAILABLE`: the download runs; the button is shown and disabled, "Downloading Update".
    Downloading {
        version: String,
    },
    /// `UPDATE_DOWNLOADED`: "Update Ready!", the button is live.
    Ready {
        version: String,
    },
}

impl State {
    /// Whether a check may start: not while a download runs. A ready update still allows one, which can only replace
    /// it with something newer.
    pub fn allows_check(&self) -> bool {
        !matches!(self, Self::Downloading { .. })
    }
}

/// What the Gravecord settings page shows beyond the title bar's states, which the official client keeps silent about:
/// a check running, its failure, the download's progress, the last check's time and the fetched release's notes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub checking: bool,
    /// Seconds since 1970 of the last check that finished.
    pub last_checked: Option<u64>,
    /// The last check's failure, in words, until the next check succeeds.
    pub error: Option<String>,
    /// Bytes downloaded of the total.
    pub progress: Option<(u64, u64)>,
    /// This copy was not started from an install, so nothing here could apply an update.
    pub not_installed: bool,
    /// Release notes from the last release answer on this channel.
    pub release_notes: Option<ReleaseNotes>,
}

static STATUS: Mutex<Status> = Mutex::new(Status {
    checking: false,
    last_checked: None,
    error: None,
    progress: None,
    not_installed: false,
    release_notes: None,
});

pub fn status() -> Status {
    STATUS
        .lock()
        .map_or_else(|_| Status::default(), |status| status.clone())
}

fn set_status(change: impl FnOnce(&mut Status)) {
    let changed = STATUS.lock().is_ok_and(|mut status| {
        let before = status.clone();
        change(&mut status);
        *status != before
    });
    if changed {
        notify_window();
    }
}

fn notify_window() {
    if let Ok(sender) = SENDER.lock()
        && let Some(sender) = sender.as_ref()
    {
        let _ = sender.send(Update::Updater);
    }
}

static STATE: Mutex<State> = Mutex::new(State::NotAvailable);
static READY: Mutex<Option<Ready>> = Mutex::new(None);
static SENDER: Mutex<Option<UnboundedSender<Update>>> = Mutex::new(None);

#[derive(Default)]
struct CheckRequests {
    busy: AtomicBool,
    recheck: AtomicBool,
    wake: tokio::sync::Notify,
}

impl CheckRequests {
    fn begin(&self) -> bool {
        let acquired = self
            .busy
            .compare_exchange(false, true, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
            .is_ok();
        if acquired {
            self.recheck.store(false, AtomicOrdering::Release);
        }
        acquired
    }

    fn finish(&self) {
        self.busy.store(false, AtomicOrdering::Release);
    }

    fn take_recheck(&self) -> bool {
        self.recheck.swap(false, AtomicOrdering::AcqRel)
    }

    fn request(&self, capture: bool, idle: bool) -> bool {
        // Desktop checkForUpdatesWithUpdater ignores another request while checking or downloading; with an update
        // ready it takes one only with `allowMultipleUpdates`, which a staged update here always has.
        if capture || !idle || !self.begin() {
            return false;
        }
        self.wake.notify_one();
        true
    }

    /// Like [`Self::request`], but queues one immediate follow-up check if a check is already running (used when the
    /// channel changes mid-check so the worker does not sleep an hour before checking the new channel).
    fn request_or_recheck(&self, capture: bool, idle: bool) -> bool {
        if capture || !idle {
            return false;
        }
        if self.begin() {
            self.wake.notify_one();
            true
        } else {
            self.recheck.store(true, AtomicOrdering::Release);
            false
        }
    }
}

static CHECK_REQUESTS: LazyLock<CheckRequests> = LazyLock::new(CheckRequests::default);

/// The tray's manual check wakes the existing worker; it never starts a second download.
pub fn request_check() -> bool {
    let capture = crate::storage::is_capture_run();
    if capture {
        tracing::info!("update check (capture no-op)");
    }
    CHECK_REQUESTS.request(capture, state().allows_check())
}

pub fn state() -> State {
    STATE
        .lock()
        .map_or(State::NotAvailable, |state| state.clone())
}

fn set_state(state: State) {
    if let Ok(mut current) = STATE.lock() {
        if *current == state {
            return;
        }
        *current = state;
    }
    notify_window();
}

/// The feed address in force: the environment, then the `update.feed` storage key, then the channel's feed.
pub fn configured_feed() -> Result<Url> {
    let text = std::env::var("GRAVECORD_UPDATE_FEED")
        .ok()
        .or_else(|| {
            crate::storage::get("update.feed").and_then(|value| value.as_str().map(str::to_owned))
        })
        .unwrap_or_else(|| channel().feed(repository()));
    Policy::STRICT.feed_url(&text)
}

/// The title bar button was clicked while "Update Ready!" showed: starts the verified update. On Windows the setup
/// closes the app when it is ready to replace it and starts the new one (`--launch`); on macOS a helper swaps the
/// `.app` after exit and opens it; an AppImage is replaced here. On macOS and Linux the caller quits immediately.
pub fn quit_and_install() -> Result<()> {
    let ready = READY
        .lock()
        .ok()
        .and_then(|ready| ready.clone())
        .context("no update is ready")?;
    #[cfg(target_os = "linux")]
    if let Some(target) = appimage_path() {
        return replace_appimage(
            &ready,
            &target,
            crate::storage::is_capture_run(),
            relaunch_when_closed,
        );
    }
    let exe = std::env::current_exe()?;
    let dir = installed_dir(&exe).context("this copy of gravecord is not installed")?;
    let capture = crate::storage::is_capture_run();
    if capture {
        bail!("updates are never applied from a capture run");
    }
    if cfg!(target_os = "macos") {
        verify_file(&ready.path, ready.manifest.size, &ready.manifest.sha256)?;
        apply_macos(&ready, &dir)
    } else {
        apply_with(&ready, &dir, capture, |path, args| {
            spawn_detached_launch(
                path,
                args,
                SetupWindow {
                    app_in_use: true,
                    ..Default::default()
                },
            )
        })
    }
}

/// Starts the background updater, once, and lets it reach the window of the current session. Does nothing in a
/// capture run.
pub fn attach(sender: UnboundedSender<Update>) {
    if crate::storage::is_capture_run() {
        return;
    }
    // The releases carry a Windows setup, a macOS archive and a Linux AppImage: elsewhere the app is updated by
    // replacing its archive or package, and nothing is checked or downloaded.
    if !cfg!(any(windows, target_os = "macos", target_os = "linux")) {
        let _ = sender;
        set_status(|status| status.not_installed = true);
        return;
    }
    if let Ok(mut slot) = SENDER.lock() {
        *slot = Some(sender);
    }
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("updater".into())
            .spawn(|| {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                runtime.block_on(async {
                    let mut requested = false;
                    loop {
                        if requested || CHECK_REQUESTS.begin() {
                            set_status(|status| status.checking = true);
                            let outcome = cycle().await;
                            let now = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map_or(0, |elapsed| elapsed.as_secs());
                            let error = outcome.as_ref().err().map(failure_in_words);
                            if let Err(error) = &outcome {
                                // The official client shows nothing for an update error; Settings > Gravecord does. A
                                // staged setup stays ready: only a failed download falls back.
                                tracing::debug!(error = %format!("{error:#}"), "update check failed");
                                if matches!(state(), State::Downloading { .. }) {
                                    set_state(State::NotAvailable);
                                }
                            }
                            set_status(|status| {
                                status.checking = false;
                                status.last_checked = Some(now);
                                status.error = error;
                                status.progress = None;
                            });
                            CHECK_REQUESTS.finish();
                            if CHECK_REQUESTS.take_recheck() {
                                requested = false;
                                continue;
                            }
                        }
                        let has_staged = READY.lock().ok().is_some_and(|ready| ready.is_some());
                        let sleep_for = next_check_interval(channel(), has_staged);
                        requested = tokio::select! {
                            _ = tokio::time::sleep(sleep_for) => false,
                            _ = CHECK_REQUESTS.wake.notified() => true,
                        };
                    }
                });
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "the updater thread did not start");
        }
    });
}

/// One check, and the download when something newer is offered. With a setup staged, only a version newer than it is
/// offered; it replaces the staged one once verified.
async fn cycle() -> Result<()> {
    let target = updatable();
    set_status(|status| status.not_installed = target.is_none());
    let Some((kind, running)) = target else {
        // Not an install or an AppImage: nothing here could apply an update.
        return Ok(());
    };
    let dir = crate::storage::data_dir()
        .context("no data folder")?
        .join("update");
    let feed = configured_feed()?;
    let client = build_client(&feed, Policy::STRICT)?;
    let current = current_version();
    let channel = channel();
    let staged = READY.lock().ok().and_then(|ready| ready.clone());
    let source = Source {
        client: &client,
        feed: &feed,
        policy: Policy::STRICT,
        public_key: &crate::release_key::PUBLIC_KEY,
        dir: &dir,
        kind,
        running: running.as_deref(),
    };
    let record_notes = |manifest: &Manifest| {
        let Some(body) = manifest.body.as_ref().filter(|text| !text.trim().is_empty()) else {
            return;
        };
        if let Some(staged) = staged.as_ref()
            && manifest.version != staged.manifest.version
        {
            return;
        }
        let notes = ReleaseNotes {
            version: manifest.version.clone(),
            body: body.clone(),
        };
        set_status(|status| status.release_notes = Some(notes));
    };
    let found = refresh_with_notes(
        &source,
        &current,
        channel,
        staged.as_ref(),
        RefreshHooks {
            refuse: &|_| false,
            on_release: &record_notes,
            begin: &|manifest| {
                // A staged setup keeps the "ready" state, and with it the button, while its successor downloads.
                if staged.is_none() {
                    set_state(State::Downloading {
                        version: manifest.version.to_string(),
                    });
                }
            },
            progress: &report_progress,
        },
    )
    .await?;
    let Some(ready) = found else {
        return Ok(());
    };
    if self::channel() != channel {
        // The channel changed during the download: this setup belongs to the one left.
        let _ = std::fs::remove_file(&ready.path);
        return Ok(());
    }
    if kind == Asset::Setup {
        launch::record_staged(&dir, &ready, channel);
    }
    let ready_notes = ready
        .manifest
        .body
        .as_ref()
        .filter(|text| !text.trim().is_empty())
        .map(|body| ReleaseNotes {
            version: ready.manifest.version.clone(),
            body: body.clone(),
        });
    let version = install_staged(&READY, &dir, ready);
    if let Some(notes) = ready_notes {
        set_status(|status| status.release_notes = Some(notes));
    }
    set_state(State::Ready { version });
    Ok(())
}

/// Capture only: shows `body` as the running version's release notes on Settings > Gravecord.
#[cfg(feature = "capture")]
pub fn script_release_notes(body: String) {
    let version = current_version();
    set_status(|status| status.release_notes = Some(ReleaseNotes { version, body }));
}

/// Shows a download's progress on Settings > Gravecord. A step per percent is enough for the page; every chunk would wake
/// the window thousands of times.
fn report_progress(done: u64, total: u64) {
    let percent = |bytes: u64| bytes.saturating_mul(100) / total.max(1);
    let step = status().progress.map(|(before, _)| percent(before));
    if step != Some(percent(done)) || done == total {
        set_status(|status| status.progress = Some((done, total)));
    }
}

/// What this copy updates from, and the running file: a Windows install takes the setup, a Linux
/// AppImage the release's AppImage. Anything else is not updated here.
fn updatable() -> Option<(Asset, Option<PathBuf>)> {
    #[cfg(target_os = "linux")]
    {
        appimage_path().map(|path| (Asset::AppImage, Some(path)))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let exe = std::env::current_exe().ok()?;
        installed_dir(&exe).map(|_| (Asset::Setup, Some(exe)))
    }
}

/// Swaps `ready` into `slot` before sweeping old staged files from `dir`, so `quit_and_install` never reads a
/// deleted setup path while a replacement is being committed.
fn install_staged(slot: &Mutex<Option<Ready>>, dir: &Path, ready: Ready) -> String {
    let keep = ready.path.clone();
    let version = ready.manifest.version.to_string();
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(ready);
    }
    sweep(dir, std::slice::from_ref(&keep));
    version
}

/// Where a check looks and where its download goes.
struct Source<'a> {
    client: &'a reqwest::Client,
    feed: &'a Url,
    policy: Policy,
    public_key: &'a [u8; 32],
    dir: &'a Path,
    kind: Asset,
    /// The running file an update builds on: an AppImage's blocks are reused, a small update patches the exe.
    running: Option<&'a Path>,
}

/// What a check accepts: with a setup staged only a version newer than it, otherwise the channel's rule ([`is_offer`]).
fn offer_rule(
    current: &Version,
    channel: Channel,
    staged: Option<&Version>,
    offered: &Version,
) -> bool {
    match staged {
        Some(staged) => is_update(staged, offered),
        None => is_offer(current, offered, channel),
    }
}

/// Callbacks observed by [`refresh_with_notes`] during one check/download cycle.
struct RefreshHooks<'a> {
    refuse: &'a (dyn Fn(&Version) -> bool + Sync),
    on_release: &'a dyn Fn(&Manifest),
    begin: &'a dyn Fn(&Manifest),
    progress: &'a dyn Fn(u64, u64),
}

/// [`refresh_with_notes`] without the release notes.
async fn refresh(
    source: &Source<'_>,
    current: &Version,
    channel: Channel,
    staged: Option<&Ready>,
    refuse: &(dyn Fn(&Version) -> bool + Sync),
    begin: &dyn Fn(&Manifest),
    progress: &dyn Fn(u64, u64),
) -> Result<Option<Ready>> {
    refresh_with_notes(
        source,
        current,
        channel,
        staged,
        RefreshHooks {
            refuse,
            on_release: &|_| {},
            begin,
            progress,
        },
    )
    .await
}

/// Checks the feed and, for an acceptable version that `refuse` does not turn down, downloads and verifies it
/// ([`fetch_verified`]). `begin` runs just before the download. The staged setup is deleted only after its successor is complete and verified; until then
/// it stays, so a failed or interrupted download never costs the update already waiting. Everything else in the
/// folder is removed. `None` means nothing newer was offered.
async fn refresh_with_notes(
    source: &Source<'_>,
    current: &Version,
    channel: Channel,
    staged: Option<&Ready>,
    hooks: RefreshHooks<'_>,
) -> Result<Option<Ready>> {
    let staged_version = staged.map(|ready| &ready.manifest.version);
    let accept = |offered: &Version| {
        offer_rule(current, channel, staged_version, offered) && !(hooks.refuse)(offered)
    };
    let manifest = fetch_release(source.client, source.feed, source.policy, source.kind).await?;
    // The stable channel takes releases only, whatever the address answers.
    let manifest = manifest.filter(|m| !(channel == Channel::Stable && m.prerelease));
    if let Some(manifest) = &manifest {
        (hooks.on_release)(manifest);
    }
    let found = match manifest {
        Some(manifest) if accept(&manifest.version) => Check::Available(Box::new(manifest)),
        _ => Check::NoUpdate,
    };
    tracing::debug!(
        channel = channel.key(),
        current = %current,
        staged = %staged_version.map_or_else(|| "none".to_owned(), ToString::to_string),
        offered = %match &found {
            Check::Available(manifest) => manifest.version.to_string(),
            Check::NoUpdate => "nothing newer".to_owned(),
        },
        "update check"
    );
    let mut keep: Vec<PathBuf> = staged.map(|ready| ready.path.clone()).into_iter().collect();
    let Check::Available(manifest) = found else {
        sweep(source.dir, &keep);
        return Ok(None);
    };
    let manifest = *manifest;
    let small = source
        .running
        .and_then(|exe| Some((manifest.small_update(current)?, exe)));
    let wanted = match source.kind {
        Asset::Setup => source.dir.join(final_name(&manifest.version)),
        Asset::AppImage => source.dir.join(&manifest.name),
    };
    keep.extend([
        wanted.clone(),
        partial_name(&wanted),
        PathBuf::from(format!("{}.zsync-tmp", wanted.display())),
    ]);
    sweep(source.dir, &keep);
    if let Some((small, exe)) = small {
        (hooks.begin)(&small);
        match fetch_small_update(source, &small, exe, hooks.progress).await {
            Ok(path) => {
                return Ok(Some(Ready {
                    manifest: small,
                    path,
                }));
            }
            // Offline: the whole setup would not arrive either. What did stays for the next try.
            Err(error) if error.downcast_ref::<reqwest::Error>().is_some() => return Err(error),
            Err(error) => {
                tracing::info!(
                    error = %format!("{error:#}"),
                    "the small update does not fit; downloading the whole setup"
                );
                let _ = std::fs::remove_file(partial_name(&wanted));
            }
        }
    }
    (hooks.begin)(&manifest);
    let path = match (source.kind, source.running) {
        #[cfg(target_os = "linux")]
        (Asset::AppImage, Some(running)) => {
            fetch_appimage(
                source.client,
                &manifest,
                source.dir,
                source.public_key,
                running,
                hooks.progress,
            )
            .await?
        }
        #[cfg(target_os = "linux")]
        (Asset::AppImage, None) => bail!("no running AppImage to update"),
        #[cfg(not(target_os = "linux"))]
        (Asset::AppImage, _) => bail!("AppImage updates are supported on Linux only"),
        (Asset::Setup, _) => {
            fetch_verified(
                source.client,
                &manifest,
                source.dir,
                source.public_key,
                hooks.progress,
            )
            .await?
        }
    };
    // Keep the prior staged setup on disk until the caller swaps READY in `install_staged`.
    Ok(Some(Ready { manifest, path }))
}

/// The build a small update patches, from its signed manifest: the version and the SHA-256 of its exe. `None` for a whole
/// setup.
fn patched_build(setup: &Path) -> Result<Option<(Version, [u8; 32])>> {
    let file = std::fs::read(setup)?;
    let (_, manifest, _) =
        dc_release::split_signed(&file).context("the setup carries no signed update manifest")?;
    let manifest: serde_json::Value = serde_json::from_slice(manifest)?;
    let from = &manifest["from"];
    if from.is_null() {
        return Ok(None);
    }
    Ok(Some((
        Version::parse(from["version"].as_str().unwrap_or_default())?,
        decode_hash(from["sha256"].as_str().unwrap_or_default())?,
    )))
}

/// [`fetch_verified`] for a small update, which must be made for the running `exe`: its signed manifest names that file's
/// SHA-256. Another build of the same version is refused here, before anything is closed for it.
async fn fetch_small_update(
    source: &Source<'_>,
    small: &Manifest,
    exe: &Path,
    progress: &dyn Fn(u64, u64),
) -> Result<PathBuf> {
    let path = fetch_verified(
        source.client,
        small,
        source.dir,
        source.public_key,
        progress,
    )
    .await?;
    let fits = (|| -> Result<bool> {
        let (_, wanted) = patched_build(&path)?.context("the update names no earlier build")?;
        Ok(Sha256::digest(std::fs::read(exe)?).as_slice() == wanted)
    })();
    if !matches!(fits, Ok(true)) {
        let _ = std::fs::remove_file(&path);
        fits?;
        bail!("the update was made for another build of this version");
    }
    Ok(path)
}

/// [`download`], then [`verify_signed`] against `public_key`: the setup the app may run. The digest came from the same
/// answer as the address; the signature did not. A setup whose signed manifest does not name this version and these
/// bytes is deleted and never run.
pub async fn fetch_verified(
    client: &reqwest::Client,
    manifest: &Manifest,
    dir: &Path,
    public_key: &[u8; 32],
    progress: &dyn Fn(u64, u64),
) -> Result<PathBuf> {
    let path = download(client, manifest, dir, progress).await?;
    if let Err(error) = verify_signed(&path, &manifest.version, public_key) {
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

/// Fails when a signed file is newer than the release that offers it: its version is going up and the release is not
/// renamed yet. The file is not installed under the other name; the next check finds both the same.
fn not_uploading(file: &Version, release: &Version) -> Result<()> {
    if file > release {
        bail!("{file} is being uploaded right now, try again in a few minutes");
    }
    Ok(())
}

/// Checks the update manifest a setup carries after its payload (`dc_release`), written and signed by
/// `cargo xtask package` with the release key: the Ed25519 signature against `public_key`, then that the manifest
/// names `version` and the SHA-256 and size of the bytes before it. An Authenticode signature after the manifest is
/// left out, and the two header fields it rewrites are read as zeros (`dc_release::authenticode`), so the same
/// manifest verifies before and after the setup is signed. As P.T.'s updater does, the release itself carries
/// no file of ours; a release swapped for another build, or one an outsider uploads, fails here.
pub fn verify_signed(path: &Path, version: &Version, public_key: &[u8; 32]) -> Result<()> {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    let file = std::fs::read(path).context("could not read the downloaded file")?;
    let (body, manifest, signature) =
        dc_release::split_signed(&file).context("the setup carries no signed update manifest")?;
    let key = VerifyingKey::from_bytes(public_key).context("the release key is not valid")?;
    key.verify(manifest, &Signature::from_bytes(signature))
        .map_err(|_| {
            anyhow::anyhow!("the setup's update manifest is not signed with the release key")
        })?;
    let manifest: serde_json::Value =
        serde_json::from_slice(manifest).context("the signed update manifest is not valid")?;
    if manifest["format"].as_u64() != Some(1) {
        bail!("the signed update manifest has an unknown format");
    }
    let named = manifest["version"]
        .as_str()
        .and_then(|text| Version::parse(text).ok())
        .context("the signed update manifest names no version")?;
    not_uploading(&named, version)?;
    if &named != version {
        bail!("the setup is version {named}, not the {version} the release names");
    }
    let package = &manifest["package"];
    if package["size"].as_u64() != Some(body.len() as u64) {
        bail!("the setup is not the size its signed manifest names");
    }
    let sha256 = decode_hash(package["sha256"].as_str().unwrap_or_default())?;
    if dc_release::authenticode::digest(body) != sha256 {
        bail!("the setup does not match its signed manifest");
    }
    Ok(())
}

// ---- the AppImage ----

/// The running AppImage (`$APPIMAGE`, which the AppImage runtime sets), when it is a file.
#[cfg(target_os = "linux")]
pub fn appimage_path() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_file())
}

/// A zsync control file or an update manifest larger than this is not read (a 150 MB AppImage's is about 250 KB).
#[cfg(target_os = "linux")]
const MAX_SIDECAR_BYTES: usize = 16 << 20;

#[cfg(target_os = "linux")]
async fn fetch_small(client: &reqwest::Client, url: &Url) -> Result<Vec<u8>> {
    let response = client.get(url.clone()).send().await?;
    if !response.status().is_success() {
        bail!("{} answered {}", url.path(), response.status());
    }
    read_limited(response, MAX_SIDECAR_BYTES, READ_TIMEOUT).await
}

/// Checks an AppImage's update manifest (`cargo xtask package-linux --appimage`): the Ed25519 signature over the
/// manifest against `public_key`, then that it names the release's version, the AppImage's name and size, and the
/// SHA-256 GitHub reports for it. Returns that SHA-256, which the assembled file must have.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub fn verify_appimage_manifest(
    signed: &[u8],
    release: &Manifest,
    public_key: &[u8; 32],
) -> Result<[u8; 32]> {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    let outer: serde_json::Value =
        serde_json::from_slice(signed).context("the AppImage's update manifest is not valid")?;
    let manifest = outer["manifest"]
        .as_str()
        .context("the AppImage's update manifest holds no manifest")?;
    let signature = outer["signature"].as_str().unwrap_or_default().trim();
    if signature.len() != 128 || !signature.is_ascii() {
        bail!("the AppImage's update manifest is not signed");
    }
    let mut bytes = [0u8; 64];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&signature[index * 2..index * 2 + 2], 16)
            .context("the AppImage's signature is not hex")?;
    }
    let key = VerifyingKey::from_bytes(public_key).context("the release key is not valid")?;
    key.verify(manifest.as_bytes(), &Signature::from_bytes(&bytes))
        .map_err(|_| anyhow::anyhow!("the AppImage's update manifest is not signed with the release key"))?;
    let manifest: serde_json::Value =
        serde_json::from_str(manifest).context("the signed update manifest is not valid")?;
    if manifest["format"].as_u64() != Some(1) {
        bail!("the signed update manifest has an unknown format");
    }
    let named = manifest["version"]
        .as_str()
        .and_then(|text| Version::parse(text).ok())
        .context("the signed update manifest names no version")?;
    not_uploading(&named, &release.version)?;
    if named != release.version {
        bail!("the AppImage is version {named}, not the {} the release names", release.version);
    }
    let package = &manifest["package"];
    if package["name"].as_str() != Some(release.name.as_str()) {
        bail!("the signed update manifest names another AppImage");
    }
    if package["size"].as_u64() != Some(release.size) {
        bail!("the AppImage is not the size its signed manifest names");
    }
    let sha256 = decode_hash(package["sha256"].as_str().unwrap_or_default())?;
    if sha256 != release.sha256 {
        bail!("the AppImage does not match its signed manifest");
    }
    Ok(sha256)
}

/// Downloads the release's AppImage into `dir`: its signed manifest is checked first ([`verify_appimage_manifest`]),
/// then the blocks of `running` are reused and only the others fetched by range (zsync), each checked against the
/// control file, and the whole against the control file's SHA-1 and the manifest's SHA-256. A file that fails is
/// deleted. A finished one left by an earlier run is reused when it verifies.
#[cfg(target_os = "linux")]
pub async fn fetch_appimage(
    client: &reqwest::Client,
    manifest: &Manifest,
    dir: &Path,
    public_key: &[u8; 32],
    running: &Path,
    progress: &dyn Fn(u64, u64),
) -> Result<PathBuf> {
    let assets = manifest
        .appimage
        .as_ref()
        .context("the release has no AppImage update files")?;
    std::fs::create_dir_all(dir)?;
    let signed = fetch_small(client, &assets.manifest).await?;
    let sha256 = verify_appimage_manifest(&signed, manifest, public_key)?;
    let done = dir.join(&manifest.name);
    if done.exists() {
        if verify_file(&done, manifest.size, &sha256).is_ok() {
            return Ok(done);
        }
        let _ = std::fs::remove_file(&done);
    }
    let control = zsync_rs::ControlFile::parse(&fetch_small(client, &assets.zsync).await?[..])
        .map_err(|error| anyhow::anyhow!("the AppImage's control file is not valid: {error}"))?;
    if control.length != manifest.size {
        bail!("the AppImage's control file is for another size");
    }
    // Relative block addresses resolve against the control file's folder, the release's downloads.
    let base = assets.zsync.join(".")?.to_string();
    let agent = ureq::Agent::config_builder()
        .https_only(!base.starts_with("http://127.0.0.1"))
        .timeout_connect(Some(Duration::from_secs(15)))
        .build()
        .new_agent();
    let mut assembly = zsync_rs::ZsyncAssembly::with_client(
        control,
        &done,
        Some(&base),
        zsync_rs::HttpClient::with_agent(agent),
    )
    .map_err(|error| anyhow::anyhow!("{error}"))?;
    let total = manifest.size;
    // The assembly reports from inside its own calls; the page reads the bytes it has after each.
    let have = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let counter = have.clone();
    assembly.set_progress_callback(move |done, _| counter.store(done, AtomicOrdering::Relaxed));
    let assembled = (|| -> Result<()> {
        assembly
            .submit_source_file(running)
            .map_err(|error| anyhow::anyhow!("reading the running AppImage: {error}"))?;
        progress(assembly.progress().0, total);
        while assembly
            .download_missing_blocks()
            .map_err(|error| anyhow::anyhow!("downloading the AppImage: {error}"))?
            > 0
        {
            progress(have.load(AtomicOrdering::Relaxed), total);
        }
        if !assembly.is_complete() {
            bail!("the AppImage's blocks did not all arrive");
        }
        assembly
            .complete()
            .map_err(|error| anyhow::anyhow!("finishing the AppImage: {error}"))
    })();
    if let Err(error) = assembled {
        let _ = std::fs::remove_file(PathBuf::from(format!("{}.zsync-tmp", done.display())));
        return Err(error);
    }
    progress(total, total);
    if let Err(error) = verify_file(&done, manifest.size, &sha256) {
        let _ = std::fs::remove_file(&done);
        return Err(error);
    }
    Ok(done)
}

/// Puts the verified AppImage in place of `target`, after checking it once more: copied beside it, made executable
/// and renamed over it, so `target` is always a whole AppImage. The running copy keeps reading the old file, which
/// stays until it quits. Then `relaunch` starts `target` again once this process is gone. Refused in a capture run.
#[cfg(target_os = "linux")]
pub fn replace_appimage(
    ready: &Ready,
    target: &Path,
    capture: bool,
    relaunch: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if capture {
        bail!("updates are never applied from a capture run");
    }
    verify_file(&ready.path, ready.manifest.size, &ready.manifest.sha256)?;
    let name = target
        .file_name()
        .context("the AppImage has no file name")?
        .to_string_lossy();
    let beside = target.with_file_name(format!(".{name}.update"));
    let placed = (|| -> std::io::Result<()> {
        std::fs::copy(&ready.path, &beside)?;
        std::fs::set_permissions(&beside, std::fs::Permissions::from_mode(0o755))?;
        std::fs::File::open(&beside)?.sync_all()?;
        std::fs::rename(&beside, target)
    })();
    if let Err(error) = placed {
        let _ = std::fs::remove_file(&beside);
        return Err(error).context("could not replace the AppImage");
    }
    let _ = std::fs::remove_file(&ready.path);
    relaunch(target).context("could not start the updated AppImage")
}

/// Starts `appimage` once this process has quit, as the Windows setup's `--launch` does: gravecord runs one copy at a
/// time, so the new one must not start while this one still holds the claim.
#[cfg(target_os = "linux")]
fn relaunch_when_closed(appimage: &Path) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "while kill -0 \"$1\" 2>/dev/null; do sleep 0.2; done; exec \"$2\"",
            "sh",
        ])
        .arg(std::process::id().to_string())
        .arg(appimage)
        .stdin(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .map(drop)
}

pub mod launch;
pub mod notes;
pub use notes::ReleaseNotes;

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::*;

    #[test]
    fn sweep_removes_stale_apply_dirs_and_keeps_macos_zip_part() {
        let dir = std::env::temp_dir().join(format!(
            "gc-updater-macos-sweep-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let wanted = dir.join(final_name(&Version::parse("0.6.3").unwrap()));
        let wanted_part = partial_name(&wanted);
        assert!(
            wanted_part
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".zip.part"))
        );
        let stale_apply = dir.join("apply-0.6.2");
        let other_dir = dir.join("keep-dir");
        std::fs::write(&wanted_part, b"partial").unwrap();
        std::fs::create_dir_all(stale_apply.join("extract")).unwrap();
        std::fs::write(stale_apply.join("package.zip"), b"stale").unwrap();
        std::fs::create_dir_all(&other_dir).unwrap();

        sweep(&dir, &[wanted, wanted_part.clone()]);

        assert!(wanted_part.exists());
        assert!(!stale_apply.exists());
        assert!(other_dir.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_bundle_moves_staged_app_directory() {
        let dir = std::env::temp_dir().join(format!(
            "gc-updater-macos-move-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let from = dir.join("extract/gravecord.app");
        let to = dir.join("gravecord.app.gc-new");
        std::fs::create_dir_all(from.join("Contents/MacOS")).unwrap();
        std::fs::write(from.join("Contents/MacOS/gravecord"), b"bin").unwrap();

        move_bundle(&from, &to).unwrap();

        assert!(!from.exists());
        assert!(to.join("Contents/MacOS/gravecord").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests;
