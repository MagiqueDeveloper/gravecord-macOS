//! Game detection. The official desktop client hands the detectable games list to a native process observer
//! (`setObservedGamesCallback`, module 253400) that matches running processes against each game's `executables`;
//! the web side then sorts the matches (module 397369 `RunningGameStore`). The native matcher is not part of the
//! snapshot, so [`matcher`] follows the web side's own rules for the same data: lower-cased paths with `/`
//! separators, an executable name matches when the path ends with it at a path boundary (`eU` in 397369, `PQ` in
//! module 973522), the OS must be the running one, and the blocklist of `shouldBlock` (module 760751) applies.
//!
//! [`processes`] reads the running process list, [`linux`] tells what Linux says about a program. Nothing is opened for writing and no process memory is
//! read: only the image path of each process this user may query.

pub mod linux;
pub mod matcher;
pub mod processes;

pub use linux::steam_games;
pub use matcher::{
    Blocklist, Candidate, DetectableGame, Detectables, Detected, Executable, Index, Kind, Scan,
    ThirdPartySku, normalize_path,
};
pub use processes::{
    Process, ProcessList, WindowCandidate, build_pid_paths, foreground_fills_screen,
    foreground_pid, is_console_class, is_current_process_elevated, is_process_elevated,
    is_system_helper_class, is_windowed_process_candidate, main_window, process_age, running_processes, select_main_window,
    steam_running_app_ids, window_pid, window_to_follow, windowed_programs,
};
