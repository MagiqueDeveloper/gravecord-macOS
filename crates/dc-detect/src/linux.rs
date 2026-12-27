//! What `/proc` says about a program on Linux, as pure functions over the texts of its files.
//!
//! The lists of games name next to no Linux programs: they know a game by its Windows executable or by its Steam app
//! id. A game run by Wine or Proton still has the first one, as the path Wine writes over its command line, and what
//! Steam starts runs under a `reaper` that has the second one in its arguments. Which programs draw a window is told by
//! the libraries they have loaded, as a Wayland compositor tells no program about the windows of another.

use crate::processes::{Process, build_pid_paths};
use std::collections::HashSet;
#[cfg(any(target_os = "linux", test))]
use std::path::Path;

/// The parent and the start time (in ticks since the system started) out of `/proc/<pid>/stat`. The program's name
/// stands in parentheses before them and may hold spaces and parentheses itself.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn parent_and_start(stat: &str) -> Option<(u32, u64)> {
    let mut fields = stat.get(stat.rfind(')')? + 1..)?.split_ascii_whitespace();
    let parent = fields.nth(1)?.parse().ok()?;
    let start = fields.nth(17)?.parse().ok()?;
    Some((parent, start))
}

/// The arguments of `/proc/<pid>/cmdline`, each ended by a zero byte.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn arguments(cmdline: &[u8]) -> Vec<String> {
    cmdline
        .split(|byte| *byte == 0)
        .filter(|argument| !argument.is_empty())
        .map(|argument| String::from_utf8_lossy(argument).into_owned())
        .collect()
}

/// The path of the Windows program a process is, when Wine runs one in it: `Z:\games\game.exe`. `file` is the file
/// name of what the system runs, one of Wine's loaders; the command line names the program itself, first once it runs,
/// after the loader while it starts.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn windows_program(file: &str, arguments: &[String]) -> Option<String> {
    let program = |argument: &String| {
        const END: &str = ".exe";
        let at = argument.to_ascii_lowercase().find(END)?;
        let path = argument.get(..at + END.len())?;
        // What follows is part of a longer name, not an argument in the same text.
        let rest = argument.get(at + END.len()..)?;
        (rest.is_empty() || rest.starts_with([' ', '"'])).then(|| path.trim_start_matches('"').to_owned())
    };
    if file.starts_with("wine") {
        arguments.iter().find_map(program)
    } else {
        // A loader under another name: only a Windows path in place of the program's own says so.
        arguments
            .first()
            .filter(|first| first.as_bytes().get(1) == Some(&b':'))
            .and_then(program)
    }
}

/// Whether a program with these files mapped (`/proc/<pid>/maps`) draws: it has the driver of a graphics card loaded,
/// which happens with its first picture, or Wine's own windows.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn draws(maps: &str) -> bool {
    const LOADED: [&str; 7] = [
        "libgallium",
        "libvulkan_",
        "libnvidia-glcore",
        "libnvidia-eglcore",
        "libnvidia-gpucomp",
        "winex11.",
        "winewayland.",
    ];
    maps.lines().any(|line| {
        line.rsplit_once('/').is_some_and(|(_, file)| {
            LOADED.iter().any(|name| file.starts_with(name)) || file.ends_with("_dri.so")
        })
    })
}

/// Whether the program at `path` belongs to the desktop, to Steam or to Wine itself, and is no program a person opened.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn is_desktop_part(path: &str) -> bool {
    let path = path.to_lowercase().replace('\\', "/");
    if path.get(1..).is_some_and(|rest| rest.starts_with(":/windows/")) || path.contains("/libexec/") {
        return true;
    }
    let file = Path::new(&path)
        .file_name()
        .map(|file| file.to_string_lossy().into_owned())
        .unwrap_or_default();
    const PARTS: [&str; 24] = [
        "plasma", "kwin", "kded", "krunner", "ksmserver", "ksplash", "kscreen", "kaccess", "org_kde", "xdg-desktop-portal",
        "polkit", "gnome-shell", "gsd-", "mutter", "cinnamon", "xfwm", "xfdesktop", "xwayland", "xorg", "hyprland",
        "hyprpaper", "quickshell", "steamwebhelper", "gameoverlayui",
    ];
    PARTS.iter().any(|part| file.starts_with(part))
        || matches!(
            file.as_str(),
            "steam" | "sway" | "niri" | "river" | "waybar" | "gamescope" | "swaybg" | "swww-daemon"
        )
        || file.starts_with("unitycrashhandler")
        || file.starts_with("crashreport")
}

/// The window title of a Java program that is Minecraft, which the lists tell by its title: the game's own main class,
/// the ones Prism and MultiMC start it from, or the assets every other launcher and mod loader hands it.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn java_title(file: &str, arguments: &[String]) -> Option<&'static str> {
    (file == "java"
        && arguments.iter().any(|argument| {
            matches!(
                argument.as_str(),
                "net.minecraft.client.main.Main"
                    | "org.prismlauncher.EntryPoint"
                    | "org.multimc.EntryPoint"
                    | "--assetIndex"
            )
        }))
    .then_some("Minecraft")
}

/// The games Steam runs on Linux: the app id of each `reaper` and the process under it that is the game, the newest
/// one that draws. An app without such a process, one that is still starting, is left out.
pub fn steam_games(processes: &[Process], windows: &HashSet<u32>) -> Vec<(u32, u32)> {
    let launches: Vec<(u32, u32)> = processes
        .iter()
        .filter(|process| process.name == "reaper")
        .filter_map(|process| {
            let (_, rest) = process.cmdline.as_deref()?.split_once("SteamLaunch AppId=")?;
            let digits = rest.split(|c: char| !c.is_ascii_digit()).next()?;
            Some((digits.parse().ok()?, process.pid))
        })
        .collect();
    if launches.is_empty() {
        return Vec::new();
    }
    let paths = build_pid_paths(processes);
    launches
        .into_iter()
        .filter_map(|(app, reaper)| {
            let game = processes
                .iter()
                .filter(|process| process.pid != reaper && windows.contains(&process.pid))
                .filter(|process| paths.get(&process.pid).is_some_and(|path| path.contains(&reaper)))
                .map(|process| process.pid)
                .max()?;
            Some((app, game))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|argument| (*argument).to_owned()).collect()
    }

    #[test]
    fn a_name_with_spaces_and_parentheses_does_not_move_the_numbers() {
        let rest = "S 41 1 1 0 -1 4194560 1 2 3 4 5 6 7 8 20 0 9 0 777 1000 10";
        for name in ["(game)", "(My (cool) game)", "(a ) b)"] {
            assert_eq!(parent_and_start(&format!("42 {name} {rest}")), Some((41, 777)), "{name}");
        }
        for broken in ["", "42 (game", "42 (game)", "42 (game) S", "42 (game) S x 1", "42 (game) S 41 1 1"] {
            assert_eq!(parent_and_start(broken), None, "{broken}");
        }
    }

    #[test]
    fn wine_names_the_program_it_runs() {
        assert_eq!(arguments(b"S:\\a\\b.exe\0-w\0\0"), ["S:\\a\\b.exe", "-w"]);
        let find = |file, list: &[&str]| windows_program(file, &args(list));
        let elden = r"S:\common\ELDEN RING\Game\eldenring.exe";
        assert_eq!(find("wine64-preloader", &[elden, "-x"]).as_deref(), Some(elden));
        assert_eq!(find("wine", &["/opt/wine", elden]).as_deref(), Some(elden));
        assert_eq!(find("loader", &[elden]).as_deref(), Some(elden));
        assert_eq!(
            find("wine64-preloader", &["Z:\\g\\Game.EXE -windowed"]).as_deref(),
            Some("Z:\\g\\Game.EXE")
        );
        assert_eq!(find("wineserver", &["/usr/bin/wineserver"]), None);
        assert_eq!(find("wine", &["/usr/bin/wine", "a.exexe"]), None);
        // A program of Linux that is only told about one.
        assert_eq!(find("python3", &["python3", "proton", "run", elden]), None);
        assert_eq!(find("bash", &[]), None);
    }

    #[test]
    fn a_program_draws_with_a_driver_or_a_window_of_wine() {
        let maps = |file: &str| format!("7f00-7f01 r-xp 00000000 08:01 1 /usr/lib/libc.so.6\n7f02-7f03 r-xp 0 08:01 2 {file}\n7f04-7f05 rw-p 0 00:00 0\n");
        for file in [
            "/usr/lib/libgallium-26.3.so",
            "/usr/lib/libvulkan_radeon.so",
            "/usr/lib/dri/radeonsi_dri.so",
            "/usr/lib/libnvidia-glcore.so.610.1",
            "/home/a/files/lib/wine/x86_64-unix/winex11.so",
        ] {
            assert!(draws(&maps(file)), "{file}");
        }
        for file in ["/usr/lib/libvulkan.so.1", "/usr/lib/libEGL.so.1", "/usr/lib/libwayland-client.so.0", "[heap]"] {
            assert!(!draws(&maps(file)), "{file}");
        }
        assert!(!draws(""));
    }

    #[test]
    fn parts_of_the_desktop_are_no_programs_to_add() {
        for path in [
            r"C:\windows\system32\explorer.exe",
            "/usr/bin/plasmashell",
            "/usr/bin/kwin_wayland",
            "/usr/bin/Hyprland",
            "/usr/lib/xdg-desktop-portal-kde",
            "/usr/libexec/anything",
            "/home/a/.local/share/Steam/ubuntu12_32/steam",
            r"Z:\g\UnityCrashHandler64.exe",
        ] {
            assert!(is_desktop_part(path), "{path}");
        }
        for path in ["/usr/lib/firefox/firefox", "/opt/factorio/bin/x64/factorio", r"Z:\g\Game.exe", "/usr/bin/steamlink", ""] {
            assert!(!is_desktop_part(path), "{path}");
        }
    }

    #[test]
    fn minecraft_is_told_by_what_starts_it() {
        assert_eq!(java_title("java", &args(&["java", "org.prismlauncher.EntryPoint"])), Some("Minecraft"));
        assert_eq!(java_title("java", &args(&["java", "KnotClient", "--assetIndex", "17"])), Some("Minecraft"));
        assert_eq!(java_title("java", &args(&["java", "-jar", "HMCL.jar"])), None);
        assert_eq!(java_title("firefox", &args(&["--assetIndex"])), None);
    }

    #[test]
    fn a_steam_game_is_the_newest_program_that_draws_under_its_reaper() {
        let process = |pid, parent_pid, name: &str, cmdline: &str| Process {
            pid,
            parent_pid,
            name: name.to_owned(),
            path: format!("/x/{name}"),
            cmdline: Some(cmdline.to_owned()),
            elevated: false,
        };
        let mut list = vec![
            process(10, 1, "steam", "steam"),
            process(20, 10, "reaper", "/x/reaper SteamLaunch AppId=1245620 -- /x/proton run"),
            process(21, 20, "python3", "proton run"),
            process(30, 21, "start_protected_game.exe", ""),
            process(31, 20, "eldenring.exe", ""),
            process(40, 10, "other", ""),
            process(50, 10, "reaper", "/x/reaper SteamLaunch AppId=x"),
            process(60, 10, "reaper", "/x/reaper SteamLaunch AppId=440 -- hl2"),
        ];
        let games = |list: &[Process], windows: &[u32]| steam_games(list, &windows.iter().copied().collect());
        assert_eq!(games(&list, &[30, 31, 40, 10]), [(1245620, 31)]);
        assert!(games(&list, &[40]).is_empty());
        list.remove(1);
        assert!(games(&list, &[30, 31]).is_empty());
    }
}
