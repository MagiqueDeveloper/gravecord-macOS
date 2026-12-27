//! The "Saving clip" toast's picture: the gravecord ghost winks, comes apart into a clapperboard that claps twice,
//! and turns back into the ghost.
//!
//! Both shapes are drawn as the same four pieces (the board and the three stripes of its arm) with the same number of
//! curves, so every point has one place in the ghost and one in the clapperboard. The ghost's eyes become the board's
//! two lines.

use gpui::{IntoElement, PathBuilder, Pixels, Rgba, Styled, canvas, point, px};

type Point = (f32, f32);
/// A cubic curve (start, two controls, end) in the ghost and in the clapperboard.
type Edge = ([Point; 4], [Point; 4]);

/// The drawing's units are those of `gravecord_mark.svg`, 64 to a side. This is one of them in pixels.
const UNIT: f32 = 50. / 64.;
const CENTER: Point = (32., 32.);

/// The board, then the stripes of the arm from its hinge outwards.
const BODY: [Edge; 6] = [
    ([(17., 27.), (26.79, 25.25), (36.57, 23.49), (46.36, 21.74)], [(15.8, 30.01), (26.6, 30.01), (37.4, 30.01), (48.2, 30.01)]),
    ([(46.36, 21.74), (47.51, 24.69), (47.76, 28.2), (47., 32.)], [(48.2, 30.01), (48.2, 34.87), (48.2, 39.73), (48.2, 44.59)]),
    ([(47., 32.), (46., 37.67), (45., 43.33), (44., 49.)], [(48.2, 44.59), (48.2, 47.28), (46.03, 49.45), (43.34, 49.45)]),
    ([(44., 49.), (33.67, 49.), (23.33, 49.), (13., 49.)], [(43.34, 49.45), (35.78, 49.45), (28.22, 49.45), (20.66, 49.45)]),
    ([(13., 49.), (13., 49.), (13., 49.), (13., 49.)], [(20.66, 49.45), (17.97, 49.45), (15.8, 47.28), (15.8, 44.59)]),
    ([(13., 49.), (14.33, 41.67), (15.67, 34.33), (17., 27.)], [(15.8, 44.59), (15.8, 39.73), (15.8, 34.87), (15.8, 30.01)]),
];
const LEFT: [Edge; 5] = [
    ([(19.98, 19.17), (21.34, 17.06), (23.06, 15.46), (25.09, 14.4)], [(19.32, 19.48), (20.9, 19.2), (22.48, 18.92), (24.06, 18.64)]),
    ([(25.09, 14.4), (25.72, 18.01), (26.35, 21.61), (26.98, 25.21)], [(24.06, 18.64), (22.92, 21.58), (21.77, 24.52), (20.63, 27.46)]),
    ([(26.98, 25.21), (23.65, 25.81), (20.33, 26.4), (17., 27.)], [(20.63, 27.46), (19.06, 27.74), (17.5, 28.02), (15.93, 28.29)]),
    ([(17., 27.), (17., 27.), (17., 27.), (17., 27.)], [(15.93, 28.29), (15.75, 27.23), (15.56, 26.17), (15.38, 25.12)]),
    ([(17., 27.), (17.62, 23.9), (18.62, 21.28), (19.98, 19.17)], [(15.38, 25.12), (14.91, 22.48), (16.67, 19.95), (19.32, 19.48)]),
];
const MIDDLE: [Edge; 5] = [
    ([(25.09, 14.4), (27.59, 13.11), (30.58, 12.62), (34., 13.)], [(28.92, 17.78), (30.35, 17.53), (31.78, 17.28), (33.22, 17.03)]),
    ([(34., 13.), (36., 13.2), (37.8, 13.68), (39.38, 14.4)], [(33.22, 17.03), (34.65, 16.78), (36.08, 16.54), (37.51, 16.29)]),
    ([(39.38, 14.4), (38.58, 17.41), (37.77, 20.42), (36.96, 23.42)], [(37.51, 16.29), (36.16, 19.25), (34.81, 22.22), (33.46, 25.18)]),
    ([(36.96, 23.42), (33.64, 24.02), (30.31, 24.62), (26.98, 25.21)], [(33.46, 25.18), (30.6, 25.69), (27.73, 26.21), (24.87, 26.72)]),
    ([(26.98, 25.21), (26.35, 21.61), (25.72, 18.01), (25.09, 14.4)], [(24.87, 26.72), (26.22, 23.74), (27.57, 20.76), (28.92, 17.78)]),
];
const RIGHT: [Edge; 5] = [
    ([(36.96, 23.42), (37.77, 20.42), (38.58, 17.41), (39.38, 14.4)], [(37.59, 24.44), (39.02, 21.39), (40.45, 18.34), (41.88, 15.3)]),
    ([(39.38, 14.4), (41.05, 15.16), (42.47, 16.18), (43.64, 17.42)], [(41.88, 15.3), (44.47, 15.02), (46.82, 16.89), (47.28, 19.49)]),
    ([(43.64, 17.42), (44.81, 18.65), (45.72, 20.11), (46.36, 21.74)], [(47.28, 19.49), (47.47, 20.54), (47.65, 21.59), (47.84, 22.64)]),
    ([(46.36, 21.74), (43.23, 22.3), (40.09, 22.86), (36.96, 23.42)], [(47.84, 22.64), (44.43, 23.24), (41.01, 23.84), (37.59, 24.44)]),
    ([(36.96, 23.42), (36.96, 23.42), (36.96, 23.42), (36.96, 23.42)], [(37.59, 24.44), (37.59, 24.44), (37.59, 24.44), (37.59, 24.44)]),
];
/// The lines on the board, in the order of [`EYES`].
const SLITS: [[Point; 4]; 2] = [
    [(20.66, 41.35), (30.38, 41.35), (30.38, 44.59), (20.66, 44.59)],
    [(20.66, 34.87), (38.48, 34.87), (38.48, 38.11), (20.66, 38.11)],
];
/// Where the arm turns.
const HINGE: Point = (15.96, 28.23);

/// The ghost's outline in one piece: at rest nothing may show where the pieces meet.
const GHOST: [[Point; 4]; 2] = [
    [(17., 27.), (19., 17.), (25., 12.), (34., 13.)],
    [(34., 13.), (44., 14.), (49., 22.), (47., 32.)],
];
const GHOST_FOOT: [Point; 2] = [(44., 49.), (13., 49.)];
/// The eyes with both open, and the right one shut as it is in the logo.
const EYES: [[Point; 4]; 2] = [
    [(25., 26.), (29., 27.), (27., 36.), (23., 35.)],
    [(37., 27.6), (41., 28.6), (39., 37.6), (35., 36.6)],
];
const WINK: [Point; 4] = [(35., 29.), (43., 30.), (42., 34.), (34., 33.)];

/// How far the arm opens for a clap, in degrees.
const OPEN: f32 = 17.;
/// When each clap starts, in seconds.
const CLAPS: [f32; 2] = [1.4, 1.78];
/// The arm opens over the first of these and shuts over the second.
const CLAP: (f32, f32) = (0.24, 0.08);
/// The whole animation, in seconds: a toast stays for five.
const LENGTH: f32 = 4.;

/// One moment of the animation.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    /// 0 with both eyes open, 1 with the right one shut.
    wink: f32,
    /// 0 as the ghost, 1 as the clapperboard.
    morph: f32,
    /// How far the arm is open, 0 to 1.
    open: f32,
    /// How far a clap pushes the board down, 0 to 1.
    hit: f32,
}

fn part(at: f32, start: f32, length: f32) -> f32 {
    ((at - start) / length).clamp(0., 1.)
}

fn smooth(t: f32) -> f32 {
    t * t * (3. - 2. * t)
}

fn in_out(t: f32) -> f32 {
    if t < 0.5 {
        4. * t * t * t
    } else {
        1. - (2. - 2. * t).powi(3) / 2.
    }
}

/// Goes a little past its end and comes back.
fn overshoot(t: f32) -> f32 {
    let t = t - 1.;
    1. + 2.4 * t * t * t + 1.4 * t * t
}

impl Pose {
    /// The pose `at` seconds after the toast came.
    fn at(at: f32) -> Self {
        let shut = |start| {
            if at < start {
                0.
            } else {
                overshoot(part(at, start, 0.18))
            }
        };
        let open = CLAPS
            .into_iter()
            .map(|start| {
                let t = at - start;
                if t < CLAP.0 {
                    smooth(part(t, 0., CLAP.0))
                } else {
                    1. - part(t, CLAP.0, CLAP.1).powi(2)
                }
            })
            .fold(0., f32::max);
        let hit = CLAPS
            .into_iter()
            .map(|start| 1. - (at - start - CLAP.0 - CLAP.1).abs() / 0.07)
            .fold(0., f32::max);
        Self {
            wink: shut(0.55) - smooth(part(at, 3.2, 0.12)) + shut(3.75),
            morph: in_out(part(at, 0.95, 0.38)) - in_out(part(at, 2.75, 0.38)),
            open,
            hit,
        }
    }
}

fn mix(a: Point, b: Point, t: f32) -> Point {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

fn mix_all(a: [Point; 4], b: [Point; 4], t: f32) -> [Point; 4] {
    std::array::from_fn(|i| mix(a[i], b[i], t))
}

/// Turns `p` around the hinge by `degrees`, the arm's end upwards.
fn turn(p: Point, degrees: f32) -> Point {
    let (sin, cos) = (-degrees.to_radians()).sin_cos();
    let (x, y) = (p.0 - HINGE.0, p.1 - HINGE.1);
    (HINGE.0 + x * cos - y * sin, HINGE.1 + x * sin + y * cos)
}

/// Whether the picture still moves `ms` after its toast came.
pub(super) fn playing(ms: f64) -> bool {
    ms < f64::from(LENGTH) * 1000.
}

/// The picture `ms` after its toast came, in `color` on a card of the color `behind`.
pub(super) fn clip_mark(ms: f64, color: Rgba, behind: Rgba) -> impl IntoElement {
    let pose = Pose::at((ms / 1000.).clamp(0., f64::from(LENGTH)) as f32);
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let center = bounds.center();
            let at = |(x, y): Point| {
                center
                    + point(
                        px((x - CENTER.0) * UNIT),
                        px((y - CENTER.1 + 1.2 * pose.hit) * UNIT),
                    )
            };
            let mut fill = |path: PathBuilder, color: Rgba| {
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            };
            let eyes = [
                EYES[0],
                mix_all(EYES[1], WINK, pose.wink),
            ];
            if pose.morph <= 0. {
                // The eyes are holes in it: a path fills by the even-odd rule.
                let mut path = PathBuilder::fill();
                curves(&mut path, GHOST, at);
                for corner in GHOST_FOOT {
                    path.line_to(at(corner));
                }
                path.close();
                for eye in eyes {
                    path.add_polygon(&eye.map(at), true);
                }
                fill(path, color);
                return;
            }
            let shape = |edges: &[Edge], degrees: f32| {
                let mut path = PathBuilder::fill();
                let edges = edges.iter().map(|(ghost, clapper)| {
                    mix_all(*ghost, *clapper, pose.morph).map(|p| turn(p, degrees))
                });
                curves(&mut path, edges, at);
                path.close();
                path
            };
            let degrees = OPEN * pose.open;
            fill(shape(&BODY, 0.), color);
            fill(shape(&LEFT, degrees), color);
            fill(shape(&MIDDLE, degrees), color);
            fill(shape(&RIGHT, degrees), color);
            for (eye, slit) in eyes.into_iter().zip(SLITS) {
                let mut path = PathBuilder::fill();
                path.add_polygon(&mix_all(eye, slit, pose.morph).map(at), true);
                fill(path, behind);
            }
        },
    )
    .size(px(40.))
}

/// Curves that go on from each other.
fn curves(
    path: &mut PathBuilder,
    edges: impl IntoIterator<Item = [Point; 4]>,
    at: impl Fn(Point) -> gpui::Point<Pixels>,
) {
    for (index, [start, first, last, end]) in edges.into_iter().enumerate() {
        if index == 0 {
            path.move_to(at(start));
        }
        path.cubic_bezier_to(at(end), at(first), at(last));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_piece_is_closed_in_both_shapes() {
        for edges in [&BODY[..], &LEFT, &MIDDLE, &RIGHT] {
            for (index, (ghost, clapper)) in edges.iter().enumerate() {
                let (next_ghost, next_clapper) = edges[(index + 1) % edges.len()];
                assert_eq!(ghost[3], next_ghost[0]);
                assert_eq!(clapper[3], next_clapper[0]);
            }
        }
    }

    #[test]
    fn it_starts_and_ends_as_the_ghost_and_is_a_clapperboard_between() {
        let start = Pose::at(0.);
        assert_eq!((start.wink, start.morph, start.open, start.hit), (0., 0., 0., 0.));
        let winked = Pose::at(0.9);
        assert_eq!((winked.wink, winked.morph), (1., 0.));
        let clapper = Pose::at(2.5);
        assert_eq!((clapper.morph, clapper.open, clapper.hit), (1., 0., 0.));
        assert!(Pose::at(1.64).open > 0.99 && Pose::at(2.02).open > 0.99);
        let back = Pose::at(3.5);
        assert!(back.wink.abs() < 1e-6 && back.morph == 0.);
        // The logo's own face.
        let end = Pose::at(LENGTH);
        assert!((end.wink - 1.).abs() < 1e-6);
        assert_eq!((end.morph, end.open, end.hit), (0., 0., 0.));
    }

    #[test]
    fn it_is_still_before_its_toast_goes() {
        assert!(playing(0.) && playing(3999.));
        assert!(!playing(4000.));
        assert!(f64::from(LENGTH) * 1000. < dc_overlay::notify::DURATION);
    }

    #[test]
    fn the_arm_opens_upwards_around_its_hinge() {
        assert_eq!(turn(HINGE, OPEN), HINGE);
        let tip = RIGHT[1].1[3];
        assert!(turn(tip, OPEN).1 < tip.1 - 5.);
        // And stays within the toast's 40 px.
        let top = (turn(tip, OPEN).1 - CENTER.1) * UNIT;
        assert!(top > -20., "{top}");
    }
}
