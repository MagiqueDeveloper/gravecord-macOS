//! The update window's picture ([`dc_release::update_mark`]) as pixels. GDI fills shapes with hard edges, so each
//! frame is mixed here, over the window's colour, and copied to the window whole.

use dc_release::update_mark::{Mood, Motion, OUTLINE, START, Segment, VIEW};

/// Lines each row of pixels is measured on.
const ROW_STEPS: usize = 8;
const CURVE_STEPS: usize = 24;

type Rgb = (u8, u8, u8);

pub struct Colors {
    pub window: Rgb,
    /// The part of the mark the progress has not reached.
    pub track: Rgb,
    pub fill: Rgb,
    pub eyes: Rgb,
}

/// One frame as top-down 32-bit BGRX rows.
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

/// The outline as straight lines, in pixels of the frame.
fn outline(unit: f32) -> Vec<(f32, f32)> {
    let mut points = vec![START];
    let mut from = START;
    for segment in OUTLINE {
        match segment {
            Segment::Line(to) => {
                points.push(to);
                from = to;
            }
            Segment::Curve(first, last, to) => {
                for step in 1..=CURVE_STEPS {
                    let t = step as f32 / CURVE_STEPS as f32;
                    let s = 1. - t;
                    let at = |a: f32, b: f32, c: f32, d: f32| {
                        a * s * s * s + b * 3. * s * s * t + c * 3. * s * t * t + d * t * t * t
                    };
                    points.push((
                        at(from.0, first.0, last.0, to.0),
                        at(from.1, first.1, last.1, to.1),
                    ));
                }
                from = to;
            }
        }
    }
    points
        .into_iter()
        .map(|(x, y)| ((x - VIEW[0]) * unit, (y - VIEW[1]) * unit))
        .collect()
}

/// How much of the pixel or row at `index` lies between `from` and `to`.
fn overlap(index: usize, from: f32, to: f32) -> f32 {
    (to.min(index as f32 + 1.) - from.max(index as f32)).clamp(0., 1.)
}

/// How much of each pixel lies inside the outline.
fn coverage(unit: f32, width: usize, height: usize) -> Vec<f32> {
    let points = outline(unit);
    let mut covered = vec![0.; width * height];
    let mut crossings = Vec::new();
    for row in 0..height {
        for step in 0..ROW_STEPS {
            let y = row as f32 + (step as f32 + 0.5) / ROW_STEPS as f32;
            crossings.clear();
            for line in points.windows(2) {
                let ((x0, y0), (x1, y1)) = (line[0], line[1]);
                if (y0 <= y) != (y1 <= y) {
                    crossings.push(x0 + (y - y0) / (y1 - y0) * (x1 - x0));
                }
            }
            crossings.sort_by(f32::total_cmp);
            for span in crossings.as_chunks::<2>().0 {
                let first = span[0].max(0.) as usize;
                let last = (span[1].ceil().max(0.) as usize).min(width);
                for x in first..last {
                    covered[row * width + x] += overlap(x, span[0], span[1]) / ROW_STEPS as f32;
                }
            }
        }
    }
    covered
}

fn mix(from: [f32; 3], to: [f32; 3], share: f32) -> [f32; 3] {
    std::array::from_fn(|i| from[i] + (to[i] - from[i]) * share)
}

/// The mark at `unit` pixels per unit of [`VIEW`].
pub fn frame(motion: &Motion, mood: Mood, clock: f32, unit: f32, colors: &Colors) -> Frame {
    let width = (VIEW[2] * unit).ceil() as usize;
    let height = (VIEW[3] * unit).ceil() as usize;
    let part = |(r, g, b): Rgb| [b as f32, g as f32, r as f32];
    let (window, track, fill, white) = (
        part(colors.window),
        part(colors.track),
        part(colors.fill),
        part(colors.eyes),
    );
    let fill_top = (motion.fill_top() - VIEW[1]) * unit;
    let eyes = motion.eyes(mood, clock).map(|[left, top, right, bottom]| {
        [
            (left - VIEW[0]) * unit,
            (top - VIEW[1]) * unit,
            (right - VIEW[0]) * unit,
            (bottom - VIEW[1]) * unit,
        ]
    });
    let covered = coverage(unit, width, height);
    let mut pixels = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        let inside = mix(track, fill, overlap(y, fill_top, height as f32));
        for x in 0..width {
            let mut color = mix(window, inside, covered[y * width + x].min(1.));
            for [left, top, right, bottom] in eyes {
                let share = overlap(x, left, right) * overlap(y, top, bottom);
                color = mix(color, white, share);
            }
            pixels.extend(color.map(|c| (c + 0.5) as u8));
            pixels.push(0);
        }
    }
    Frame {
        width,
        height,
        pixels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLORS: Colors = Colors {
        window: (1, 2, 3),
        track: (40, 50, 60),
        fill: (100, 110, 120),
        eyes: (255, 255, 255),
    };

    fn at(frame: &Frame, x: f32, y: f32, unit: f32) -> (u8, u8, u8) {
        let column = ((x - VIEW[0]) * unit) as usize;
        let row = ((y - VIEW[1]) * unit) as usize;
        let pixel = &frame.pixels[(row * frame.width + column) * 4..];
        (pixel[2], pixel[1], pixel[0])
    }

    #[test]
    fn the_mark_fills_from_its_foot_at_every_scale() {
        for unit in [6., 12., 15., 18., 24.] {
            let mood = Mood::Working(0.5);
            let motion = Motion::default().settled(mood, 0.);
            let frame = frame(&motion, mood, 0., unit, &COLORS);
            assert_eq!(frame.pixels.len(), frame.width * frame.height * 4);
            // Outside, the empty top, the filled foot and an eye that straddles the level.
            assert_eq!(at(&frame, 2.1, 2.6, unit), COLORS.window);
            assert_eq!(at(&frame, 13.5, 13., unit), COLORS.window);
            assert_eq!(at(&frame, 8.5, 5., unit), COLORS.track);
            assert_eq!(at(&frame, 7.5, 11., unit), COLORS.fill);
            assert_eq!(at(&frame, 6.5, 8., unit), COLORS.eyes);
        }
    }

    #[test]
    fn the_shape_has_its_area() {
        let unit = 12.;
        let covered: f32 = coverage(unit, 144, 132).iter().sum();
        // The outline's area by the shoelace formula.
        let points = outline(unit);
        let area: f32 = points
            .windows(2)
            .map(|line| line[0].0 * line[1].1 - line[1].0 * line[0].1)
            .sum::<f32>()
            .abs()
            / 2.;
        assert!((covered - area).abs() < area * 0.005, "{covered} {area}");
    }
}
