#[cfg(windows)]
#[path = "../dc-release/src/version_info.rs"]
#[allow(dead_code)]
mod version_info;

fn main() {
    #[cfg(not(windows))]
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=../../app/assets/branding/gravecord/app/gravecord.ico");
        println!("cargo:rerun-if-changed=../../app/Cargo.toml");
        println!("cargo:rerun-if-changed=../dc-release/src/version_info.rs");
        println!("cargo:rerun-if-changed=setup.rc");
        println!("cargo:rerun-if-changed=setup.manifest.xml");
        println!("cargo:rerun-if-env-changed=GRAVECORD_BUILD_VERSION");
        let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
        std::fs::copy(
            "../../app/assets/branding/gravecord/app/gravecord.ico",
            out.join("gravecord.ico"),
        )
        .unwrap();
        // The setup carries the version of the app it installs.
        let manifest = std::fs::read_to_string("../../app/Cargo.toml").unwrap();
        let version = version_info::build_version(&manifest).expect("a version in app/Cargo.toml");
        std::fs::write(
            out.join("version.rc"),
            version_info::rc(&version_info::Binary {
                description: "gravecord-macOS Setup",
                internal_name: "gravecord-setup",
                version: &version,
            }),
        )
        .unwrap();
        embed_resource::compile(
            "setup.rc",
            embed_resource::ParamsIncludeDirs([out.as_path()]),
        )
        .manifest_required()
        .unwrap();
    }
}
