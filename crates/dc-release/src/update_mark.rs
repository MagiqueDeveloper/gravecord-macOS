//! The picture of the two update windows, the app's (`app/src/ui/update_splash.rs`) and the setup's
//! (`dc-setup/src/update_ui.rs`): the gravecord mark, which fills up from its foot with the progress while its eyes
//! follow it. Only the shape and its motion are here, in the mark's own units; each window draws them its own way.

/// The box the mark is drawn in: left, top, width and height.
pub const VIEW: [f32; 4] = [2., 2.5, 12., 11.];
/// Where the outline starts; [`OUTLINE`] goes on from there and ends in this point. The head is flat on top and its
/// curves run on into the sides: the 16px icon's outline meets in a corner there, which shows as a tip at this size.
pub const START: (f32, f32) = (3., 13.);
/// The outline after [`START`].
pub const OUTLINE: [Segment; 6] = [
    Segment::Line((3.85, 7.)),
    Segment::Curve((4.2, 4.4), (5.6, 3.), (7.9, 3.)),
    Segment::Line((8.9, 3.)),
    Segment::Curve((11.6, 3.), (13.04, 4.8), (12.65, 7.6)),
    Segment::Line((11.9, 13.)),
    Segment::Line(START),
];
const HEAD: f32 = 3.;
const FOOT: f32 = 13.;
/// Left, top, right and bottom of the open eyes. They shut towards [`EYE_LINE`].
const EYES: [[f32; 4]; 2] = [[6., 7., 7., 9.], [9., 7., 11., 8.]];
const EYE_LINE: f32 = 8.;
/// How far the eyes look to either side.
const LOOK: f32 = 0.6;
/// What is left of the height of a shut eye.
const SHUT: f32 = 0.18;
/// Seconds one blink takes, and from one to the next.
const BLINK: f32 = 0.16;
const BLINK_EVERY: f32 = 3.4;
const BLINK_EVERY_DONE: f32 = 0.7;
/// How fast the level and the look close in on where they belong, per second.
const EASE: f32 = 9.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    Line((f32, f32)),
    /// A cubic curve: its two control points and its end.
    Curve((f32, f32), (f32, f32), (f32, f32)),
}

/// What the window is doing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mood {
    /// Working without a known progress: the mark is empty and looks around.
    Searching,
    /// The progress, 0 to 1.
    Working(f32),
    /// Finished; the level stays where it is.
    Done,
    /// Stopped by an error; the eyes are shut and nothing moves.
    Failed,
}

/// Where the mark is between two frames.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    level: f32,
    look: f32,
}

impl Motion {
    /// Moves on by `passed` seconds; `clock` is the time since the window opened.
    pub fn step(&mut self, mood: Mood, clock: f32, passed: f32) {
        let share = 1. - (-EASE * passed.max(0.)).exp();
        self.level += (self.level_for(mood) - self.level) * share;
        self.look += (look_for(mood, clock) - self.look) * share;
    }

    /// Where the mark ends up in `mood`, without the way there.
    pub fn settled(mut self, mood: Mood, clock: f32) -> Self {
        self.level = self.level_for(mood);
        self.look = look_for(mood, clock);
        self
    }

    fn level_for(&self, mood: Mood) -> f32 {
        match mood {
            Mood::Searching => 0.,
            Mood::Working(progress) => progress.clamp(0., 1.),
            Mood::Done | Mood::Failed => self.level,
        }
    }

    /// How much of the mark is filled, 0 to 1.
    pub fn level(&self) -> f32 {
        self.level
    }

    /// The height the filled part starts at.
    pub fn fill_top(&self) -> f32 {
        FOOT - (FOOT - HEAD) * self.level.clamp(0., 1.)
    }

    /// Left, top, right and bottom of the eyes.
    pub fn eyes(&self, mood: Mood, clock: f32) -> [[f32; 4]; 2] {
        let open = open_for(mood, clock);
        let height = |y: f32| EYE_LINE + (y - EYE_LINE) * open;
        EYES.map(|[left, top, right, bottom]| {
            [
                left + self.look,
                height(top),
                right + self.look,
                height(bottom),
            ]
        })
    }
}

fn look_for(mood: Mood, clock: f32) -> f32 {
    match mood {
        // A clipped sine: it rests at each side before it looks back.
        Mood::Searching => ((clock * 1.7).sin() * 1.7).clamp(-1., 1.) * LOOK,
        Mood::Working(progress) => (progress.clamp(0., 1.) * 2. - 1.) * LOOK,
        Mood::Done | Mood::Failed => 0.,
    }
}

/// How far the eyes are open, [`SHUT`] to 1.
fn open_for(mood: Mood, clock: f32) -> f32 {
    let every = match mood {
        Mood::Failed => return SHUT,
        Mood::Done => BLINK_EVERY_DONE,
        Mood::Searching | Mood::Working(_) => BLINK_EVERY,
    };
    // The first blink comes after the first wait, not as the window opens.
    let into = clock.max(0.) % every - (every - BLINK);
    if into < 0. {
        return 1.;
    }
    SHUT + (1. - SHUT) * (into / BLINK * 2. - 1.).abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_follows_the_progress_and_never_passes_it() {
        let mut motion = Motion::default();
        for frame in 0..240 {
            motion.step(Mood::Working(0.6), frame as f32 / 60., 1. / 60.);
            assert!(motion.level() <= 0.6);
        }
        assert!((motion.level() - 0.6).abs() < 0.001);
        assert!((motion.fill_top() - 7.).abs() < 0.02);
        // Out-of-range progress stays inside the mark.
        let full = motion.settled(Mood::Working(7.), 0.);
        assert_eq!(full.fill_top(), HEAD);
        let empty = motion.settled(Mood::Searching, 0.);
        assert_eq!(empty.fill_top(), FOOT);
    }

    /// A corner where the head's curves meet reads as a pointed tip.
    #[test]
    fn the_head_has_no_corner() {
        let mut from = START;
        let mut heading: Option<f32> = None;
        // The two corners at the foot are meant.
        for segment in &OUTLINE[..5] {
            let (first, last, to) = match *segment {
                Segment::Line(to) => (to, from, to),
                Segment::Curve(first, last, to) => (first, last, to),
            };
            let out = (first.1 - from.1).atan2(first.0 - from.0);
            if let Some(heading) = heading {
                assert!((out - heading).abs() < 0.03, "a corner at {from:?}");
            }
            heading = Some((to.1 - last.1).atan2(to.0 - last.0));
            from = to;
        }
    }

    #[test]
    fn a_finished_or_failed_window_keeps_its_level() {
        let half = Motion::default().settled(Mood::Working(0.5), 0.);
        for mood in [Mood::Done, Mood::Failed] {
            let mut motion = half;
            motion.step(mood, 1., 1.);
            assert_eq!(motion.level(), 0.5);
        }
    }

    #[test]
    fn the_eyes_stay_in_the_mark_blink_and_stay_shut_after_a_failure() {
        let height = |eye: [f32; 4]| eye[3] - eye[1];
        let motion = Motion::default().settled(Mood::Working(1.), 0.);
        let [left, right] = motion.eyes(Mood::Working(1.), 0.);
        assert_eq!((height(left), height(right)), (2., 1.));
        assert!(right[2] < 12.);
        let shut = motion.eyes(Mood::Working(1.), BLINK_EVERY - BLINK / 2.);
        assert!(height(shut[0]) < 0.4);
        for clock in [0., 1., 2.7] {
            assert!(height(motion.eyes(Mood::Failed, clock)[0]) < 0.4);
        }
        let mut seen = (0f32, 0f32);
        for frame in 0..600 {
            let at = look_for(Mood::Searching, frame as f32 / 60.);
            seen = (seen.0.min(at), seen.1.max(at));
        }
        assert_eq!(seen, (-LOOK, LOOK));
    }
}
