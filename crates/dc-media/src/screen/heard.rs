//! Applications the user silenced in the volume mixer, kept out of a share's sound.
//!
//! Process loopback follows an application's volume and its mute for ordinary streams, but a game's spatial sound
//! (`ISpatialAudioClient`) is captured as loud as it plays even while the application is muted: viewers hear what the
//! user does not. A shared window whose application is silenced therefore sends silence. A whole-screen share cannot
//! leave one more application out of its one capture, so while a silenced application plays, the others are captured
//! one by one ([`super::app_audio`]).

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// One mixer entry of an application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Sound {
    pub(super) pid: u32,
    pub(super) silent: bool,
    pub(super) active: bool,
}

/// An application captured on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Heard {
    pub(super) pid: u32,
    pub(super) active: bool,
}

/// Which process started which.
struct Tree(HashMap<u32, u32>);

impl Tree {
    /// `entries` are (pid, parent pid).
    fn new(entries: &[(u32, u32)]) -> Self {
        Self(entries.iter().copied().collect())
    }

    /// Whether `pid` is `root` or was started below it.
    fn within(&self, mut pid: u32, root: u32) -> bool {
        // Pids are reused, so the parents can form a loop.
        for _ in 0..64 {
            if pid == root {
                return true;
            }
            match self.0.get(&pid) {
                Some(parent) if *parent > 1 => pid = *parent,
                _ => return false,
            }
        }
        false
    }
}

/// Each application once: silent when all its entries are, active when any is.
fn applications(sounds: &[Sound]) -> Vec<Sound> {
    let mut found: Vec<Sound> = Vec::new();
    for sound in sounds.iter().filter(|sound| sound.pid > 1) {
        match found.iter_mut().find(|known| known.pid == sound.pid) {
            Some(known) => {
                known.silent &= sound.silent;
                known.active |= sound.active;
            }
            None => found.push(*sound),
        }
    }
    found
}

/// Whether a silenced application plays now.
fn silenced_plays(sounds: &[Sound]) -> bool {
    applications(sounds)
        .iter()
        .any(|sound| sound.silent && sound.active)
}

/// The applications to capture so that everything audible is heard once and nothing silenced is. A capture takes a
/// process with all it started, so one that started another audible application stands for both, and one that started
/// a silenced application, or this process with its call, is left out.
fn audible(sounds: &[Sound], processes: &[(u32, u32)], own: u32) -> Vec<Heard> {
    let tree = Tree::new(processes);
    let all = applications(sounds);
    let fit: Vec<&Sound> = all
        .iter()
        .filter(|sound| !sound.silent && !tree.within(sound.pid, own))
        .filter(|sound| !tree.within(own, sound.pid))
        .filter(|sound| {
            !all.iter()
                .any(|other| other.silent && tree.within(other.pid, sound.pid))
        })
        .collect();
    fit.iter()
        .filter(|sound| {
            !fit.iter()
                .any(|other| other.pid != sound.pid && tree.within(sound.pid, other.pid))
        })
        .map(|sound| Heard {
            pid: sound.pid,
            active: fit
                .iter()
                .any(|other| other.active && tree.within(other.pid, sound.pid)),
        })
        .collect()
}

/// Whether everything the process `root` and those it started have in the mixer is silenced.
fn tree_silenced(sounds: &[Sound], processes: &[(u32, u32)], root: u32) -> bool {
    let tree = Tree::new(processes);
    let mut mine = sounds
        .iter()
        .filter(|sound| tree.within(sound.pid, root))
        .peekable();
    mine.peek().is_some() && mine.all(|sound| sound.silent)
}

/// How long the applications stay captured one by one after the last silenced one stopped: each change of captures
/// costs a moment of sound, and a game between two sounds is not done playing.
const LINGER: Duration = Duration::from_secs(10);

/// Reads the mixer; made and used on one thread.
pub(super) struct Mixer {
    #[cfg(windows)]
    reader: Option<dc_winaudio::AppSounds>,
    /// When a silenced application last played.
    silenced_at: Option<Instant>,
}

impl Mixer {
    pub(super) fn new() -> Self {
        Self {
            #[cfg(windows)]
            reader: dc_winaudio::AppSounds::new()
                .inspect_err(|error| tracing::warn!(%error, "the volume mixer cannot be read"))
                .ok(),
            silenced_at: None,
        }
    }

    #[cfg(windows)]
    fn sounds(&self) -> Vec<Sound> {
        let read = self.reader.as_ref().and_then(|reader| reader.read().ok());
        read.unwrap_or_default()
            .into_iter()
            .map(|sound| Sound {
                pid: sound.pid,
                silent: sound.silent,
                active: sound.active,
            })
            .collect()
    }

    /// Elsewhere what is captured of an application already has its volume.
    #[cfg(not(windows))]
    fn sounds(&self) -> Vec<Sound> {
        Vec::new()
    }

    /// The applications a whole-screen share captures one by one, or `None` while one capture of everything will do.
    pub(super) fn one_by_one(&mut self) -> Option<Vec<Heard>> {
        let sounds = self.sounds();
        let now = Instant::now();
        if silenced_plays(&sounds) {
            self.silenced_at = Some(now);
        }
        if self
            .silenced_at
            .is_none_or(|at| now.saturating_duration_since(at) >= LINGER)
        {
            self.silenced_at = None;
            return None;
        }
        Some(audible(
            &sounds,
            &super::app_audio::processes(),
            std::process::id(),
        ))
    }

    /// Whether the user silenced the application a window share hears.
    pub(super) fn silenced(&self, root: u32) -> bool {
        let sounds = self.sounds();
        sounds.iter().any(|sound| sound.silent)
            && tree_silenced(&sounds, &super::app_audio::processes(), root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(pid: u32, silent: bool, active: bool) -> Sound {
        Sound {
            pid,
            silent,
            active,
        }
    }

    fn pids(heard: &[Heard]) -> Vec<u32> {
        heard.iter().map(|heard| heard.pid).collect()
    }

    const OWN: u32 = 100;

    #[test]
    fn only_a_silenced_application_that_plays_matters() {
        assert!(!silenced_plays(&[]));
        assert!(!silenced_plays(&[sound(8, false, true)]));
        assert!(!silenced_plays(&[sound(8, true, false)]));
        assert!(silenced_plays(&[
            sound(8, true, true),
            sound(12, false, true)
        ]));
        // Silenced on one output and heard on another: the user hears it.
        assert!(!silenced_plays(&[
            sound(8, true, true),
            sound(8, false, false)
        ]));
    }

    #[test]
    fn everything_else_is_heard_once() {
        let processes = [(8, 4), (12, 4), (16, 12), (20, 4), (OWN, 4), (104, OWN)];
        let sounds = [
            sound(8, true, true),
            // A browser and the process that plays for it.
            sound(12, false, false),
            sound(16, false, true),
            sound(20, false, false),
            // The system's own sounds have no process; an embedded page is captured by other means.
            sound(0, false, true),
            sound(104, false, true),
        ];
        assert_eq!(
            audible(&sounds, &processes, OWN),
            [
                Heard {
                    pid: 12,
                    active: true
                },
                Heard {
                    pid: 20,
                    active: false
                }
            ]
        );
    }

    /// The shell started both the silenced game and this program: capturing it would send the game and the call.
    #[test]
    fn what_started_the_silenced_application_or_this_one_is_left_out() {
        let processes = [(8, 4), (12, 8), (16, 4), (OWN, 16), (20, 12)];
        let sounds = [
            sound(8, false, true),
            sound(12, true, true),
            sound(16, false, true),
            sound(20, false, true),
        ];
        assert_eq!(pids(&audible(&sounds, &processes, OWN)), [20]);
    }

    #[test]
    fn parents_in_a_loop_end() {
        let tree = Tree::new(&[(8, 12), (12, 8)]);
        assert!(tree.within(8, 12));
        assert!(!tree.within(8, 16));
    }

    #[test]
    fn a_shared_window_is_silent_once_all_its_sound_is() {
        let processes = [(8, 4), (12, 8), (16, 4)];
        assert!(tree_silenced(&[sound(12, true, true)], &processes, 8));
        assert!(!tree_silenced(
            &[sound(12, true, true), sound(8, false, false)],
            &processes,
            8
        ));
        assert!(!tree_silenced(&[sound(16, true, true)], &processes, 8));
        assert!(!tree_silenced(&[], &processes, 8));
    }
}
