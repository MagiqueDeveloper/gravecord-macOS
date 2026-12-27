//! Naming and recognising programs the lists of games do not know by their file: a game that runs inside a shared
//! runtime (`javaw.exe`), a build that is only called `game.exe`, and a game that says what it is over rich presence.
//! None of this is in the pinned client, which lists all of them as their bare file name under "Add it!".

use dc_detect::{DetectableGame, Detectables};
use dc_state::local_activity::LocalActivityStore;
use dc_state::running_games::Game;
use std::collections::HashMap;

/// Longest name taken from a window title (the name input's `maxLength`).
const NAME_LIMIT: usize = 128;

/// Runtimes many different programs share: their file says nothing, their window title does.
fn is_shared_runtime(exe_name: &str) -> bool {
    matches!(exe_name, "javaw.exe" | "java.exe" | "javaw" | "java")
}

/// Whether a file name without its extension tells nobody which program it is.
fn says_nothing(stem: &str) -> bool {
    let stem = stem.to_ascii_lowercase();
    stem.ends_with("-shipping")
        || matches!(
            stem.as_str(),
            "java"
                | "javaw"
                | "python"
                | "pythonw"
                | "nw"
                | "electron"
                | "dotnet"
                | "mono"
                | "love"
                | "godot"
                | "game"
                | "client"
                | "launcher"
                | "main"
                | "app"
                | "application"
                | "start"
                | "play"
                | "win64"
                | "win32"
                | "x64"
                | "x86"
        )
}

/// Programs that are never the game being played, even when they fill the screen: browsers, players, editors, tools
/// that show another screen.
pub fn is_everyday_program(exe_path: &str) -> bool {
    // Candidates carry normalized paths. Electron, for instance, can be either an editor or a game.
    let program = dc_detect::matcher::macos_app_bundle_path(exe_path).unwrap_or(exe_path);
    let exe_name = program.rsplit('/').next().unwrap_or(program);
    super::is_non_game_window_host(exe_name)
        || matches!(
            exe_name,
            "vlc.exe"
                | "mpv.exe"
                | "mpvnet.exe"
                | "mpc-hc.exe"
                | "mpc-hc64.exe"
                | "mpc-be64.exe"
                | "potplayer.exe"
                | "potplayermini64.exe"
                | "wmplayer.exe"
                | "plex.exe"
                | "stremio.exe"
                | "spotify.exe"
                | "foobar2000.exe"
                | "aimp.exe"
                | "powerpnt.exe"
                | "winword.exe"
                | "excel.exe"
                | "acrobat.exe"
                | "photoshop.exe"
                | "blender.exe"
                | "obs64.exe"
                | "obs32.exe"
                | "mstsc.exe"
                | "parsecd.exe"
                | "moonlight.exe"
                | "anydesk.exe"
                | "teamviewer.exe"
                | "windowsterminal.exe"
                | "wezterm-gui.exe"
                | "alacritty.exe"
                | "code.exe"
                | "code - insiders.exe"
                | "cursor.exe"
                | "windsurf.exe"
                | "zed.exe"
                | "devenv.exe"
                | "sublime_text.exe"
                | "notepad++.exe"
                | "idea64.exe"
                | "pycharm64.exe"
                | "webstorm64.exe"
                | "clion64.exe"
                | "rider64.exe"
                | "rustrover64.exe"
                | "phpstorm64.exe"
                | "goland64.exe"
                | "datagrip64.exe"
                | "studio64.exe"
                | "vlc.app"
                | "mpv.app"
                | "iina.app"
                | "quicktime player.app"
                | "plex.app"
                | "stremio.app"
                | "spotify.app"
                | "music.app"
                | "tv.app"
                | "keynote.app"
                | "preview.app"
                | "microsoft powerpoint.app"
                | "microsoft word.app"
                | "microsoft excel.app"
                | "blender.app"
                | "obs.app"
                | "parsec.app"
                | "moonlight.app"
                | "anydesk.app"
                | "teamviewer.app"
                | "terminal.app"
                | "iterm.app"
                | "ghostty.app"
                | "wezterm.app"
                | "alacritty.app"
                | "visual studio code.app"
                | "visual studio code - insiders.app"
                | "cursor.app"
                | "windsurf.app"
                | "zed.app"
                | "xcode.app"
                | "sublime text.app"
                | "intellij idea.app"
                | "pycharm.app"
                | "webstorm.app"
                | "clion.app"
                | "rider.app"
                | "rustrover.app"
                | "phpstorm.app"
                | "goland.app"
                | "datagrip.app"
                | "android studio.app"
        )
}

/// The part of a window title that names the program: "Minecraft* 1.21.1 - Multiplayer" is "Minecraft 1.21.1".
fn name_from_title(title: &str) -> Option<String> {
    let first = [" - ", " \u{2013} ", " \u{2014} ", " | "]
        .iter()
        .filter_map(|mark| title.find(mark))
        .min()
        .map_or(title, |at| &title[..at]);
    let name: String = first
        .replace('*', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(NAME_LIMIT)
        .collect();
    (!name.is_empty()).then_some(name)
}

/// What to call a program that is on no list: its file name, or its window's title when the file name says nothing.
pub fn name_program(stem: &str, title: Option<&str>) -> String {
    if says_nothing(stem)
        && let Some(name) = title.and_then(name_from_title)
    {
        return name;
    }
    stem.to_owned()
}

/// Whether `title` is `name`, alone or with a version after it ("Minecraft 1.8.9", "Minecraft* 1.21 - Multiplayer").
fn title_is(title: &str, name: &str) -> bool {
    let Some(rest) = title
        .get(..name.len())
        .filter(|start| start.eq_ignore_ascii_case(name))
        .map(|_| &title[name.len()..])
    else {
        return false;
    };
    let after = rest.trim_start_matches(['*', ' ']);
    rest.trim().is_empty() || (after.len() < rest.len() && after.starts_with(|c: char| c.is_ascii_digit()))
}

/// The game a shared runtime runs, by its window title. The lists tell Minecraft from other Java programs by its
/// main class, and every mod loader and launcher starts it from a class of its own.
pub fn game_in_runtime<'a>(
    lists: &'a Detectables,
    exe_name: &str,
    title: &str,
) -> Option<&'a DetectableGame> {
    if !is_shared_runtime(exe_name) {
        return None;
    }
    let title = title.trim();
    lists
        .games
        .iter()
        .filter(|game| game.name.len() >= 4 && title_is(title, &game.name))
        .max_by_key(|game| game.name.len())
}

/// Games that name themselves: a program on no list that set a "Playing" rich presence from its own window is what it
/// says it is. It stays that game until its window is gone, also while it has no activity set. Moves those from
/// `candidates` to `games`; `named` is what is known by process id.
pub fn adopt_rich_presence(
    named: &mut HashMap<u32, (String, String)>,
    local: &LocalActivityStore,
    candidates: &mut Vec<Game>,
    games: &mut Vec<Game>,
) {
    for entry in local.application_activities().values() {
        let activity = &entry.activity;
        if let Some(pid) = entry.pid.and_then(|pid| u32::try_from(pid).ok())
            && activity["type"].as_i64().unwrap_or(0) == 0
            && let Some(id) = activity["application_id"].as_str()
            && let Some(name) = activity["name"].as_str()
            && !name.trim().is_empty()
        {
            named.insert(pid, (id.to_owned(), name.to_owned()));
        }
    }
    named.retain(|pid, _| candidates.iter().any(|game| game.pid == Some(*pid)));
    candidates.retain(|candidate| {
        let Some((id, name)) = candidate
            .pid
            .and_then(|pid| named.get(&pid))
            .filter(|_| !is_everyday_program(&candidate.exe_path))
        else {
            return true;
        };
        games.push(Game {
            id: Some(id.clone()),
            name: Some(name.clone()),
            pid_path: candidate.pid.into_iter().collect(),
            ..candidate.clone()
        });
        false
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lists() -> Detectables {
        Detectables {
            games: DetectableGame::list_from_json(&json!([
                {"id": "1", "name": "Minecraft", "executables": []},
                {"id": "2", "name": "Mine", "executables": []},
                {"id": "3", "name": "RuneLite", "executables": []},
            ])),
            ..Detectables::default()
        }
    }

    #[test]
    fn a_java_game_is_told_by_its_window_title_whatever_started_it() {
        let lists = lists();
        let find = |title| game_in_runtime(&lists, "javaw.exe", title).map(|game| game.name.to_string());
        for title in [
            "Minecraft 1.8.9",
            "Minecraft* 1.21.1",
            "Minecraft 1.20.1 - Multiplayer (3rd-party Server)",
            "minecraft",
        ] {
            assert_eq!(find(title).as_deref(), Some("Minecraft"), "{title}");
        }
        assert_eq!(find("RuneLite").as_deref(), Some("RuneLite"));
        for title in ["Minecraft Launcher", "Minecraft2", "MinecraftModEditor 3", "Mined 4", "", "\u{130}stanbul"] {
            assert_eq!(find(title), None, "{title}");
        }
        assert!(game_in_runtime(&lists, "chrome.exe", "Minecraft 1.8.9").is_none());
    }

    #[test]
    fn a_program_is_named_by_its_title_only_when_its_file_says_nothing() {
        assert_eq!(name_program("Outlast", Some("Some title")), "Outlast");
        assert_eq!(name_program("javaw", Some("Lunar Client 1.8.9 (v2.1) - Hypixel")), "Lunar Client 1.8.9 (v2.1)");
        assert_eq!(name_program("Foo-Win64-Shipping", Some("Foo* | build 3")), "Foo");
        assert_eq!(name_program("game", None), "game");
        assert_eq!(name_program("game", Some("  ")), "game");
    }

    fn program(pid: u32, exe: &str) -> Game {
        Game {
            name: Some(exe.trim_end_matches(".exe").to_owned()),
            exe_path: format!("c:/x/{exe}"),
            pid: Some(pid),
            ..Game::default()
        }
    }

    #[test]
    fn a_program_that_sets_a_playing_presence_is_the_game_it_names_until_its_window_is_gone() {
        let mut local = LocalActivityStore::default();
        let activity = |kind: i64, name: &str| Some(json!({"type": kind, "name": name, "application_id": "77"}));
        local.update(1, Some(10), activity(0, "SkyBlock"), None);
        local.update(2, Some(11), activity(2, "A song"), None);
        local.update(3, Some(12), activity(0, "An editor"), None);
        local.update(4, None, activity(0, "A plugin"), None);
        let mut named = HashMap::new();
        let windows = || vec![program(10, "javaw.exe"), program(11, "player.exe"), program(12, "code.exe")];
        let run = |named: &mut _, local: &_, mut candidates: Vec<Game>| {
            let mut games = Vec::new();
            adopt_rich_presence(named, local, &mut candidates, &mut games);
            (games, candidates.len())
        };
        let (games, left) = run(&mut named, &local, windows());
        assert_eq!((games.len(), left), (1, 2));
        assert_eq!(games[0].name.as_deref(), Some("SkyBlock"));
        assert_eq!(games[0].id.as_deref(), Some("77"));
        // Back in the menu the mod clears its activity: still the same game.
        local.update(1, Some(10), None, None);
        assert_eq!(run(&mut named, &local, windows()).0.len(), 1);
        // Its window closed, and the number went to another program.
        run(&mut named, &local, Vec::new());
        assert_eq!(run(&mut named, &local, vec![program(10, "other.exe")]).0.len(), 0);
    }
}
