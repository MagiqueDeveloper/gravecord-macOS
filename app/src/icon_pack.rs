//! The files of `app/assets/icons` and the home button's picture, held in the program itself. The build puts them in
//! one block (`build.rs`).

static BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icons.bin"));
include!(concat!(env!("OUT_DIR"), "/icons.rs"));

/// The icon at `path`. `None` when `path` is not one for the program to hold, `Some(None)` when there is no such icon:
/// a file would be looked for again in every frame.
pub(crate) fn get(path: &str) -> Option<Option<&'static [u8]>> {
    match PLACES.binary_search_by(|(known, _, _)| (*known).cmp(path)) {
        Ok(index) => {
            let (_, begin, end) = PLACES[index];
            Some(BYTES.get(begin as usize..end as usize))
        }
        Err(_) => path.starts_with("icons/").then_some(None),
    }
}

/// Brings the icons into memory from a thread of its own, so the first frame that shows one does not wait for that
/// part of the program to be read.
pub(crate) fn warm() {
    let _ = std::thread::Builder::new()
        .name("icons".to_owned())
        .stack_size(64 * 1024)
        .spawn(|| {
            const PAGE: usize = 4096;
            std::hint::black_box(BYTES.iter().step_by(PAGE).fold(0, |all, byte| all ^ byte));
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AssetSource as _;

    #[test]
    fn every_icon_loads_without_its_file() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons");
        let assets = crate::Assets {
            root: std::path::PathBuf::from("no such folder"),
        };
        let home = "branding/gravecord/ui/rail_home.svg";
        assert!(assets.load(home).unwrap().is_some());
        let mut icons = 1;
        for file in std::fs::read_dir(folder).unwrap() {
            let file = file.unwrap();
            let path = format!("icons/{}", file.file_name().to_str().unwrap());
            let loaded = assets.load(&path).unwrap();
            assert_eq!(
                loaded.as_deref(),
                Some(&*std::fs::read(file.path()).unwrap()),
                "{path}"
            );
            icons += 1;
        }
        assert_eq!(icons, PLACES.len());
        assert!(assets.load("no such folder.svg").unwrap().is_none());
    }

    #[test]
    fn an_icon_that_does_not_exist_is_not_looked_for_on_the_disk() {
        let there = std::env::temp_dir().join(format!("gravecord-icon-{}", std::process::id()));
        std::fs::create_dir_all(there.join("icons")).unwrap();
        for path in ["icons/only here.svg", "only here.svg"] {
            std::fs::write(there.join(path), "x").unwrap();
        }
        let assets = crate::Assets {
            root: there.clone(),
        };
        assert!(assets.load("icons/only here.svg").unwrap().is_none());
        assert!(assets.load("only here.svg").unwrap().is_some());
        let _ = std::fs::remove_dir_all(there);
    }
}
