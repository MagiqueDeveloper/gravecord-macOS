//! Manual Mac updates. Keep the verified download separate from the one-use
//! installation folder. Only the helper touches the app after Gravecord exits.
use super::{Channel, Ready, State, Version, launch, set_state, verify_signed_bytes};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use uuid::Uuid;

const HELPER: &str = "Contents/Helpers/gravecord-updater";

/// Reuse the download offline, never the install-at-launch path.
pub(super) fn saved_update(
    dir: &Path,
    current: &Version,
    channel: Channel,
    key: &[u8; 32],
) -> Option<Ready> {
    let bytes = fs::read(dir.join(launch::STAGED_RECORD)).ok()?;
    let record: launch::StagedRecord = serde_json::from_slice(&bytes).ok()?;
    if record.size > super::MAX_SETUP_BYTES
        || Version::parse(&record.version).ok()?.is_nightly() != (channel == Channel::Nightly)
    {
        return None;
    }
    if matches!(
        launch::plan_staged(current, channel, &record, None),
        launch::StagedPlan::Discard(_)
    ) {
        return None;
    }
    launch::verify_staged(dir, &record, key).ok()
}

pub(super) fn restore() {
    if super::updatable().is_none() {
        return;
    }
    let Some(dir) = crate::storage::data_dir() else {
        return;
    };
    let channel = super::channel();
    let Some(ready) = saved_update(
        &dir.join("update"),
        &super::current_version(),
        channel,
        &crate::release_key::PUBLIC_KEY,
    ) else {
        return;
    };
    // The user can change channel while a large archive is being verified.
    if let Ok(mut slot) = super::READY.lock()
        && channel == super::channel()
        && slot.is_none()
    {
        let version = ready.manifest.version.to_string();
        *slot = Some(ready);
        set_state(State::Ready { version });
    }
}

fn workspace(app: &Path, id: Uuid) -> Result<PathBuf> {
    Ok(app
        .parent()
        .context("the app has no enclosing folder")?
        .join(format!(".gravecord-update-{id}")))
}

fn wait_for(helper: &mut Child, marker: &Path) -> Result<()> {
    let start = Instant::now();
    loop {
        ensure!(
            helper.try_wait()?.is_none(),
            "the Mac updater stopped before it was ready"
        );
        if marker.is_file() {
            return Ok(());
        }
        ensure!(
            start.elapsed() < Duration::from_secs(15),
            "the Mac updater did not respond"
        );
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// Verify the exact bytes that go to ditto, even if the worker replaces a
/// download while the user clicks Restart to Update.
fn unpack(ready: &Ready, folder: &Path) -> Result<()> {
    let file = fs::read(&ready.path).context("could not read the downloaded update")?;
    ensure!(
        file.len() as u64 == ready.manifest.size
            && Sha256::digest(&file).as_slice() == ready.manifest.sha256,
        "the update has changed since it was downloaded"
    );
    let body = verify_signed_bytes(
        &file,
        &ready.manifest.version,
        &crate::release_key::PUBLIC_KEY,
    )?;
    let zip = folder.join("package.zip");
    let extract = folder.join("extract");
    fs::write(&zip, body)?;
    fs::create_dir(&extract)?;
    let status = Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(&zip)
        .arg(&extract)
        .status()
        .context("could not unpack the update")?;
    ensure!(
        status.success(),
        "ditto failed to extract the update ({status})"
    );
    fs::remove_file(zip)?;
    let app = extract.join("gravecord.app");
    ensure!(
        app.join("Contents/Resources/install.manifest").is_file(),
        "missing install manifest"
    );
    ensure!(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&app)
            .status()?
            .success(),
        "the updated app failed code signature verification"
    );
    Ok(())
}

pub(super) fn install(ready: &Ready, app: &Path) -> Result<()> {
    let name = app.file_name().context("missing Mac bundle name")?;
    let folder = workspace(app, Uuid::new_v4())?;
    // A private sibling keeps the atomic swap on one volume. Never reuse or
    // erase a previous attempt's backup, including after an interrupted update.
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&folder)
        .context("Move Gravecord to a writable folder and try again")?;
    let result = (|| {
        let path = folder.join("gravecord-updater");
        fs::copy(app.join(HELPER), &path).context("could not stage the Mac updater")?;
        let mut helper = Command::new(path)
            .arg(name)
            .arg(ready.manifest.version.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("could not start the Mac updater")?;
        let prepare = (|| {
            wait_for(&mut helper, &folder.join("visible"))?;
            unpack(ready, &folder)?;
            fs::write(folder.join("prepared"), [])?;
            wait_for(&mut helper, &folder.join("accepted"))?;
            fs::write(folder.join("commit"), [])?;
            Ok(())
        })();
        if prepare.is_err() {
            let _ = helper.kill();
            let _ = helper.wait();
        }
        prepare
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(folder);
    }
    result
}

/// Acknowledge only this launch. The helper compares both the child PID and
/// target version. Neither a stale marker nor another instance can finish it.
pub(super) fn drawn() {
    let Some(id) = std::env::var("GRAVECORD_UPDATE_ID")
        .ok()
        .and_then(|s| Uuid::parse_str(&s).ok())
    else {
        return;
    };
    let Some(app) = std::env::current_exe()
        .ok()
        .and_then(|p| super::installed_dir(&p))
    else {
        return;
    };
    if let Ok(folder) = workspace(&app, id) {
        let path = folder.join(format!("drawn-{}", std::process::id()));
        let written = fs::write(
            path.with_extension("tmp"),
            super::current_version().to_string(),
        )
        .and_then(|_| fs::rename(path.with_extension("tmp"), path));
        if let Err(error) = written {
            tracing::warn!(%error, "could not notify the Mac updater");
        }
    }
}
