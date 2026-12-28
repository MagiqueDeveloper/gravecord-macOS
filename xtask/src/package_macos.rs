use crate::package;
use anyhow::{Context, Result, bail, ensure};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[path = "../../app/src/notifications/macos_icon.rs"]
mod macos_icon;

/// The release asset the macOS updater downloads (`app/src/updater.rs`).
pub const UPDATE_ASSET: &str = "gravecord-aarch64-macos.zip";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Options {
    debug: bool,
    nightly: bool,
    allow_dirty: bool,
}

impl Options {
    fn parse(args: &[&str]) -> Result<Self> {
        let mut opts = Self::default();
        let mut i = 0;
        while i < args.len() {
            match args[i] {
                "--debug" => opts.debug = true,
                "--allow-dirty" => opts.allow_dirty = true,
                "--channel" => {
                    let Some(value) = args.get(i + 1).copied() else {
                        bail!("--channel requires `stable` or `nightly`");
                    };
                    opts.nightly = parse_channel(value)?;
                    i += 1;
                }
                arg if arg.starts_with("--channel=") => {
                    opts.nightly = parse_channel(&arg["--channel=".len()..])?;
                }
                other => {
                    bail!(
                        "unknown option {other:?}; usage: cargo xtask package-macos [--debug] [--channel stable|nightly] [--allow-dirty]"
                    );
                }
            }
            i += 1;
        }
        Ok(opts)
    }
}

fn parse_channel(value: &str) -> Result<bool> {
    match value {
        "stable" => Ok(false),
        "nightly" => Ok(true),
        other => bail!("unknown channel {other:?}; expected `stable` or `nightly`"),
    }
}

pub fn run(repo: &Path, args: &[&str]) -> Result<()> {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        bail!("package-macos must run natively on an Apple Silicon Mac");
    }
    let opts = Options::parse(args)?;
    let channel = if opts.nightly { "nightly" } else { "stable" };
    let base = package::app_version(repo)?;
    let version = if opts.nightly {
        package::nightly_version(&base)?
    } else {
        base
    };
    let (commit, dirty) = if opts.debug || opts.allow_dirty {
        (None, None)
    } else if let Ok(source) = package::read_source(repo) {
        let dirty = package::verdict(&source, opts.allow_dirty)?;
        (Some(source.commit), Some(dirty))
    } else {
        (None, None)
    };
    let keys_dir = package::keys_dir()?;
    let (key, key_written) = package::release_key(repo, Some(&keys_dir), opts.allow_dirty)?;
    let key = key.expect("release_key returns a key when a keys directory is passed");
    let dirty = if key_written { Some(true) } else { dirty };
    let binary = build_executable(
        repo,
        opts.debug,
        opts.nightly.then_some(version.as_str()),
        commit.as_deref(),
        dirty,
    )?;
    let profile = if opts.debug { "debug" } else { "release" };
    let dist = if opts.nightly {
        package::dist_dir(repo).join("nightly").join("macos")
    } else {
        package::dist_dir(repo).join("macos")
    };
    fs::create_dir_all(&dist)?;
    let staging = tempfile::Builder::new()
        .prefix(".gravecord-")
        .tempdir_in(&dist)?;
    let staged_bundle = staging.path().join("gravecord.app");
    stage(repo, &staged_bundle, &binary, &version)?;
    verify_architecture(&staged_bundle.join("Contents/MacOS/gravecord"))?;
    run_command(
        Command::new("codesign")
            .args(["--force", "--sign", "-"])
            .arg(&staged_bundle),
    )?;
    run_command(
        Command::new("codesign")
            .args(["--verify", "--strict", "--deep"])
            .arg(&staged_bundle),
    )?;

    let plain_archive = staging.path().join("plain.zip");
    run_command(
        Command::new("ditto")
            .args(["-c", "-k", "--keepParent"])
            .arg(&staged_bundle)
            .arg(&plain_archive),
    )?;
    run_command(Command::new("unzip").arg("-tq").arg(&plain_archive))?;
    let body = fs::read(&plain_archive).context("could not read the macOS zip")?;
    let signed = package::sign_named(&body, &version, channel, UPDATE_ASSET, &key)?;
    let archive_name = if opts.debug {
        format!("gravecord-{version}-aarch64-macos-debug.zip")
    } else {
        UPDATE_ASSET.to_owned()
    };
    let staged_archive = staging.path().join(&archive_name);
    fs::write(&staged_archive, &signed)
        .with_context(|| format!("could not write {}", staged_archive.display()))?;

    // Keep the previous release usable if preparation fails or another packager is publishing.
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dist.join(".publish.lock"))?;
    lock.lock()?;
    let output_dir = dist.join(format!("{profile}-aarch64"));
    fs::create_dir_all(&output_dir)?;
    let bundle = output_dir.join("gravecord.app");
    let archive = dist.join(&archive_name);
    let backup = staging.path().join("previous.app");
    if let Err(error) = publish(&staged_bundle, &staged_archive, &bundle, &archive, &backup) {
        if backup.try_exists().unwrap_or(true) {
            let recovered = staging.keep().join("previous.app");
            return Err(error.context(format!(
                "previous app bundle retained at {}",
                recovered.display()
            )));
        }
        return Err(error);
    }
    fs::write(dist.join("version.txt"), format!("{version}\n"))?;
    println!("{}", bundle.display());
    println!("{}", archive.display());
    if opts.nightly {
        println!(
            "publish: the `nightly` pre-release of the update repository, its name `{version}`, {UPDATE_ASSET} as its asset"
        );
    } else {
        println!("publish: a release tagged v{version} with {UPDATE_ASSET}");
    }
    Ok(())
}

fn build_executable(
    repo: &Path,
    debug: bool,
    nightly_version: Option<&str>,
    commit: Option<&str>,
    dirty: Option<bool>,
) -> Result<PathBuf> {
    let mut build = Command::new("cargo");
    match nightly_version {
        Some(version) => {
            build
                .env("GRAVECORD_CHANNEL", "nightly")
                .env("GRAVECORD_BUILD_VERSION", version);
        }
        None => {
            build
                .env_remove("GRAVECORD_CHANNEL")
                .env_remove("GRAVECORD_BUILD_VERSION");
        }
    }
    if let Some(commit) = commit {
        build.env("GRAVECORD_BUILD_COMMIT", commit);
    }
    if let Some(dirty) = dirty {
        build.env("GRAVECORD_BUILD_DIRTY", if dirty { "1" } else { "0" });
    }
    build.current_dir(repo).args([
        "build",
        "--locked",
        "-p",
        "gravecord",
        "--bin",
        "gravecord",
        "--message-format=json-render-diagnostics",
    ]);
    if !debug {
        build.arg("--release");
    }
    let output = build
        .stderr(Stdio::inherit())
        .output()
        .with_context(|| format!("could not run {build:?}"))?;
    ensure!(
        output.status.success(),
        "{build:?} exited with {}",
        output.status
    );
    executable_artifact(&output.stdout).context("Cargo did not report a gravecord executable")
}

fn executable_artifact(messages: &[u8]) -> Option<PathBuf> {
    messages
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .filter(|message| {
            message["reason"] == "compiler-artifact"
                && message["target"]["name"] == "gravecord"
                && message["target"]["kind"]
                    .as_array()
                    .is_some_and(|kind| kind.len() == 1 && kind[0] == "bin")
        })
        .find_map(|message| message["executable"].as_str().map(PathBuf::from))
}

fn verify_architecture(binary: &Path) -> Result<()> {
    // Xcode 16.4 expects the input before the operation. An arm64 slice alone would allow a universal build.
    let output = Command::new("xcrun")
        .arg("lipo")
        .arg(binary)
        .arg("-archs")
        .stderr(Stdio::inherit())
        .output()
        .context("could not inspect the staged executable with lipo")?;
    ensure!(
        output.status.success(),
        "lipo exited with {}",
        output.status
    );
    let arch = String::from_utf8(output.stdout)?;
    ensure!(
        arch.trim() == "arm64",
        "expected an arm64 executable, got {:?}",
        arch.trim()
    );
    Ok(())
}

fn publish(
    staged_bundle: &Path,
    staged_archive: &Path,
    bundle: &Path,
    archive: &Path,
    backup: &Path,
) -> Result<()> {
    let had_bundle = match fs::rename(bundle, backup) {
        Ok(()) => true,
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => return Err(error).context("could not set aside the previous app bundle"),
    };
    let mut published_bundle = false;
    let result = (|| {
        fs::rename(staged_bundle, bundle).context("could not publish the app bundle")?;
        published_bundle = true;
        fs::rename(staged_archive, archive).context("could not publish the ZIP archive")
    })();
    if let Err(error) = result {
        let rollback = (|| -> std::io::Result<()> {
            if published_bundle {
                fs::rename(bundle, staged_bundle)?;
            }
            if had_bundle {
                fs::rename(backup, bundle)?;
            }
            Ok(())
        })();
        return match rollback {
            Ok(()) => Err(error),
            Err(recovery) => Err(error.context(format!("publish rollback failed: {recovery}"))),
        };
    }
    Ok(())
}

/// Sign nested code before signing the outer bundle. The helper survives the
/// replacement of gravecord.app and must not rely on any resource inside it.
fn stage_updater(repo: &Path, contents: &Path) -> Result<()> {
    let helpers = contents.join("Helpers");
    fs::create_dir_all(&helpers)?;
    let binary = helpers.join("gravecord-updater");
    run_command(
        Command::new("xcrun")
            .current_dir(repo.join("xtask/macos/updater"))
            .args(["swiftc", "-O", "-target", "arm64-apple-macos15.0"])
            .args(["Update.swift", "Splash.swift", "main.swift", "-o"])
            .arg(std::path::absolute(&binary)?),
    )?;
    verify_architecture(&binary)?;
    run_command(
        Command::new("codesign")
            .args(["--force", "--sign", "-"])
            .arg(&binary),
    )
}

fn stage(repo: &Path, bundle: &Path, binary: &Path, version: &str) -> Result<()> {
    let contents = bundle.join("Contents");
    let executable = contents.join("MacOS");
    let resources = contents.join("Resources");
    std::fs::create_dir_all(&executable)?;
    std::fs::copy(binary, executable.join("gravecord"))?;
    stage_updater(repo, &contents)?;
    let info = contents.join("Info.plist");
    std::fs::write(
        &info,
        include_str!("../macos/Info.plist").replace("__VERSION__", version),
    )?;
    run_command(Command::new("plutil").arg("-lint").arg(&info))?;
    let assets = repo.join("app/assets");
    package::mirror(&assets, &resources.join("app/assets"))?;
    // Marks an installed app for the updater (`updater::installed_dir`); portable/dev copies omit it.
    std::fs::write(
        resources.join("install.manifest"),
        format!("version {version}\n"),
    )?;
    let source = std::fs::read(assets.join("branding/gravecord/app/gravecord_256.png"))?;
    let icon_png = resources.join("gravecord-dock.png");
    std::fs::write(&icon_png, macos_icon::padded_png(&source)?)?;
    let converted = run_command(
        Command::new("sips")
            .args(["-s", "format", "icns"])
            .arg(&icon_png)
            .arg("--out")
            .arg(resources.join("gravecord.icns")),
    );
    std::fs::remove_file(icon_png)?;
    converted
}

fn run_command(command: &mut Command) -> Result<()> {
    let status = command
        .status()
        .with_context(|| format!("could not run {command:?}"))?;
    if !status.success() {
        bail!("{command:?} exited with {status}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_parse_channels_and_flags() {
        assert_eq!(Options::parse(&[]).unwrap(), Options::default());
        assert_eq!(
            Options::parse(&["--channel", "nightly"]).unwrap(),
            Options {
                nightly: true,
                ..Options::default()
            }
        );
        assert_eq!(
            Options::parse(&["--channel=nightly", "--allow-dirty", "--debug"]).unwrap(),
            Options {
                debug: true,
                nightly: true,
                allow_dirty: true,
            }
        );
        assert_eq!(
            Options::parse(&["--channel", "stable"]).unwrap(),
            Options::default()
        );
        assert!(Options::parse(&["--channel"]).is_err());
        assert!(Options::parse(&["--channel", "beta"]).is_err());
        assert!(Options::parse(&["--unknown"]).is_err());
    }

    #[test]
    fn finds_the_executable_reported_for_explicit_targets() {
        let artifacts = br#"
{"reason":"compiler-artifact","target":{"name":"gravecord","kind":["lib"]},"executable":null}
{"reason":"compiler-artifact","target":{"name":"helper","kind":["bin"]},"executable":"/target/debug/helper"}
{"reason":"compiler-artifact","target":{"name":"gravecord","kind":["bin"]},"executable":"/target/aarch64-apple-darwin/debug/gravecord"}
{"reason":"build-finished","success":true}
"#;
        assert_eq!(
            executable_artifact(artifacts),
            Some(PathBuf::from(
                "/target/aarch64-apple-darwin/debug/gravecord"
            ))
        );
    }

    #[test]
    fn archive_publish_failure_restores_the_previous_bundle() {
        let scratch = tempfile::tempdir().unwrap();
        let bundle = scratch.path().join("gravecord.app");
        let archive = scratch.path().join("gravecord.zip");
        let staged_bundle = scratch.path().join("staged.app");
        let staged_archive = scratch.path().join("staged.zip");
        let backup = scratch.path().join("previous.app");
        fs::create_dir(&bundle).unwrap();
        fs::create_dir(&staged_bundle).unwrap();
        // A directory at the archive path prevents atomic replacement with a file.
        fs::create_dir(&archive).unwrap();
        fs::write(bundle.join("version"), "previous").unwrap();
        fs::write(staged_bundle.join("version"), "new").unwrap();
        fs::write(&staged_archive, "archive").unwrap();

        assert!(publish(&staged_bundle, &staged_archive, &bundle, &archive, &backup).is_err());
        assert_eq!(
            fs::read_to_string(bundle.join("version")).unwrap(),
            "previous"
        );
        assert_eq!(
            fs::read_to_string(staged_bundle.join("version")).unwrap(),
            "new"
        );
        assert!(archive.is_dir());
        assert!(!backup.exists());
    }
}
