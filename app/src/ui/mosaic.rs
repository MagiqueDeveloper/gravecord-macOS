//! The media mosaic of a message with several pictures (module 349878 and `oneByOneGrid_idVBIj` and its siblings in the
//! stylesheet): one picture alone, two side by side, three as one tall and two short, four as a square grid, and more
//! as a row of one or two followed by rows of three squares. The block is at most 550 wide, with 4px between cells.

pub(super) const MAX_WIDTH: f32 = 550.;
const GAP: f32 = 4.;
/// `oneByTwoGrid`: a row of one or two pictures is at most this tall.
const ROW_MAX_HEIGHT: f32 = 280.;
/// `oneByTwoLayoutThreeGrid` and `twoByTwoGrid`: the three- and four-picture blocks are at most this tall. A picture
/// alone in its row, and the tall one of three, are fitted to this height.
const TALL: f32 = 350.;
/// The height the two short pictures of three and each of four are fitted to.
const SHORT: f32 = 173.;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Block {
    /// One or two cells side by side (`oneByTwoGrid`), each `(width, height)`.
    Row(Vec<(f32, f32)>),
    /// `oneByTwoLayoutThreeGrid`: a tall cell on the left, two short ones stacked on the right.
    Three { left: (f32, f32), right: (f32, f32) },
    /// `twoByTwoGrid` or `threeByThreeGrid`: `columns` cells to a row.
    Grid {
        columns: usize,
        cell: (f32, f32),
        count: usize,
    },
}

/// The scale LazyImage gives a mosaic picture (`getRatio` of module 619517, `V` of module 515718): the larger of the
/// two scales that reach `max_width` by `max_height`, never above 1, so the picture covers its cell. A square
/// picture keeps its size.
fn cover_scale(size: (u32, u32), max_width: f32, max_height: f32) -> f32 {
    if size.0 == size.1 {
        return 1.;
    }
    let (width, height) = (size.0.max(1) as f32, size.1.max(1) as f32);
    (max_width / width).max(max_height / height).min(1.)
}

/// How tall a picture fitted to `max_width` by `max_height` is in a cell `cell_width` wide. LazyImage scales it by
/// `cover_scale` and cuts it to that box (`getDisplayDimensions`), and the image's `loadingOverlay` keeps the shape
/// of what is left at the cell's width (its `aspect-ratio`, modules 251843 and 710793).
fn cell_height(size: (u32, u32), cell_width: f32, max_width: f32, max_height: f32) -> f32 {
    let scale = cover_scale(size, max_width, max_height);
    let width = (size.0.max(1) as f32 * scale).round().min(max_width);
    let height = (size.1.max(1) as f32 * scale).round().min(max_height);
    cell_width * height / width.max(1.)
}

/// The blocks for `sizes.len()` pictures in a column `width` wide, top to bottom, and how many pictures each takes.
pub(super) fn layout(sizes: &[(u32, u32)], width: f32) -> Vec<(Block, usize)> {
    let width = width.min(MAX_WIDTH);
    // Module 349878 fits each of two pictures to half the 550 block (`em`), and one alone to the whole block (`ec`).
    let half = ((MAX_WIDTH - GAP) / 2.).round();
    let row = |items: &[(u32, u32)]| {
        let cell = ((width - GAP * (items.len() as f32 - 1.)) / items.len() as f32).round();
        let (max_width, max_height) = if items.len() == 1 {
            (MAX_WIDTH, TALL)
        } else {
            (half, half)
        };
        // The row is as tall as its tallest picture, and the rest stretch to it.
        let height = items
            .iter()
            .map(|size| cell_height(*size, cell, max_width, max_height))
            .fold(0., f32::max)
            .min(ROW_MAX_HEIGHT);
        Block::Row(vec![(cell, height.round()); items.len()])
    };
    match sizes.len() {
        0 | 1 => Vec::new(),
        2 => vec![(row(sizes), 2)],
        3 => {
            // `eh`: the first picture fitted to 364 by 350 on the left, the other two fitted to 182 by 173 and
            // stacked on the right; both sides take the taller one's height.
            let solo = (2. * (MAX_WIDTH - GAP) / 3.).round();
            let left = (2. * (width - GAP) / 3.).round();
            let right = (left / 2.).round();
            let stacked = cell_height(sizes[1], right, solo / 2., SHORT)
                + GAP
                + cell_height(sizes[2], right, solo / 2., SHORT);
            let height = cell_height(sizes[0], left, solo, TALL)
                .max(stacked)
                .min(TALL)
                .round();
            vec![(
                Block::Three {
                    left: (left, height),
                    right: (right, ((height - GAP) / 2.).round()),
                },
                3,
            )]
        }
        4 => {
            // `ex`: each picture fitted to 273 by 173; both rows take the tallest, the grid at most 350 tall.
            let cell = ((width - GAP) / 2.).round();
            let height = sizes
                .iter()
                .map(|size| cell_height(*size, cell, half, SHORT))
                .fold(0., f32::max)
                .min((TALL - GAP) / 2.);
            vec![(
                Block::Grid {
                    columns: 2,
                    cell: (cell, height.round()),
                    count: 4,
                },
                4,
            )]
        }
        count => {
            let lead = count % 3;
            let cell = ((width - 2. * GAP) / 3.).round();
            let mut blocks = Vec::new();
            if lead > 0 {
                blocks.push((row(&sizes[..lead]), lead));
            }
            blocks.push((
                Block::Grid {
                    columns: 3,
                    cell: (cell, cell),
                    count: count - lead,
                },
                count - lead,
            ));
            blocks
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(count: usize) -> Vec<(u32, u32)> {
        vec![(1000, 800); count]
    }

    #[test]
    fn three_pictures_are_one_tall_and_two_short() {
        // The measured official block: 364 wide and 350 tall beside two 182 by 173 cells.
        let blocks = layout(&square(3), 550.);
        assert_eq!(
            blocks,
            vec![(
                Block::Three {
                    left: (364., 350.),
                    right: (182., 173.)
                },
                3
            )]
        );
    }

    #[test]
    fn two_pictures_share_the_row() {
        let blocks = layout(&square(2), 550.);
        match &blocks[0].0 {
            Block::Row(cells) => {
                assert_eq!(cells.len(), 2);
                assert_eq!(cells[0].0, 273.);
                assert!(cells[0].1 <= 273.);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_cell_is_as_tall_as_its_picture_cut_to_cover_it() {
        // Two screenshots, 605 by 228 and 462 by 255: each keeps its height in a 273 wide cell, so the row is 255
        // tall, not the 151 that fitting the taller one inside its cell gives.
        assert_eq!(
            layout(&[(605, 228), (462, 255)], 550.),
            vec![(Block::Row(vec![(273., 255.); 2]), 2)]
        );
        // Photos larger than the cell fill the square of half the block.
        assert_eq!(
            layout(&square(2), 550.),
            vec![(Block::Row(vec![(273., 273.); 2]), 2)]
        );
        // A narrower column keeps each picture's shape at the narrower cell.
        assert_eq!(
            layout(&[(605, 228), (462, 255)], 300.),
            vec![(Block::Row(vec![(148., 138.); 2]), 2)]
        );
        // A wide picture alone in its row is cut to cover 550 by 350, then the row stops at 280.
        let seven: Vec<(u32, u32)> = vec![(2000, 500); 7];
        assert_eq!(layout(&seven, 550.)[0].0, Block::Row(vec![(550., 280.)]));
        // Small pictures of three and four keep their own height.
        assert_eq!(
            layout(&[(200, 150); 3], 550.),
            vec![(
                Block::Three {
                    left: (364., 304.),
                    right: (182., 150.)
                },
                3
            )]
        );
        assert_eq!(
            layout(&[(100, 50); 4], 550.),
            vec![(
                Block::Grid {
                    columns: 2,
                    cell: (273., 137.),
                    count: 4
                },
                4
            )]
        );
    }

    #[test]
    fn four_make_a_grid_and_more_lead_with_a_row() {
        assert!(matches!(
            layout(&square(4), 550.)[0].0,
            Block::Grid {
                columns: 2,
                count: 4,
                ..
            }
        ));
        let five = layout(&square(5), 550.);
        assert_eq!(five.len(), 2);
        assert!(matches!(&five[0].0, Block::Row(cells) if cells.len() == 2));
        assert!(matches!(
            five[1].0,
            Block::Grid {
                columns: 3,
                count: 3,
                cell: (181., 181.)
            }
        ));
        let seven = layout(&square(7), 550.);
        assert!(matches!(&seven[0].0, Block::Row(cells) if cells.len() == 1));
        let six = layout(&square(6), 550.);
        assert_eq!(six.len(), 1);
    }

    #[test]
    fn a_narrow_column_shrinks_the_block() {
        let blocks = layout(&square(3), 400.);
        assert!(matches!(blocks[0].0, Block::Three { left, .. } if left.0 < 364.));
    }
}
