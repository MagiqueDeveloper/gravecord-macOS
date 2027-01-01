//! Grids of equal tiles, laid out row by row.
//!
//! gpui rounds every length to whole device pixels before the layout, so tiles and gaps that fill a `flex_wrap` box
//! exactly come out a few pixels wider than it at some scales (a display at 125 or 175 %, or the app's own zoom), and
//! the last tile of every row falls to the next line. Here the number of tiles in a row is given, and a row that comes
//! out too wide takes the pixels from its tiles.

use gpui::{AnyElement, Div, IntoElement, ParentElement as _, Styled as _, div, px};

/// How many tiles `tile` wide and `gap` apart fit in `width`; at least one.
pub(in crate::ui) fn columns_in(width: f32, tile: f32, gap: f32) -> usize {
    (((width + gap) / (tile + gap) + 0.001).floor() as usize).max(1)
}

/// `tiles`, `columns` to a row, `gap` apart both ways. The box is a column of rows: `items_center` centres them.
pub(in crate::ui) fn tile_rows(
    columns: usize,
    gap: f32,
    tiles: impl IntoIterator<Item = impl IntoElement>,
) -> Div {
    let mut rows = TileRows::new(columns, gap);
    for tile in tiles {
        rows.push(tile);
    }
    rows.finish()
}

/// [`tile_rows`] for tiles that come one at a time.
pub(in crate::ui) struct TileRows {
    columns: usize,
    gap: f32,
    grid: Div,
    row: Vec<AnyElement>,
    count: usize,
}

impl TileRows {
    pub(in crate::ui) fn new(columns: usize, gap: f32) -> Self {
        Self {
            columns: columns.max(1),
            gap,
            grid: div().flex().flex_col().gap(px(gap)),
            row: Vec::new(),
            count: 0,
        }
    }

    pub(in crate::ui) fn push(&mut self, tile: impl IntoElement) {
        self.count += 1;
        self.row.push(tile.into_any_element());
        if self.row.len() == self.columns {
            self.end_row();
        }
    }

    /// The tiles so far.
    pub(in crate::ui) fn count(&self) -> usize {
        self.count
    }

    /// An element on a line of its own.
    pub(in crate::ui) fn push_line(&mut self, line: impl IntoElement) {
        self.end_row();
        self.add(line.into_any_element());
    }

    pub(in crate::ui) fn finish(mut self) -> Div {
        self.end_row();
        self.grid
    }

    fn end_row(&mut self) {
        if !self.row.is_empty() {
            let tiles = std::mem::take(&mut self.row);
            let row = div().flex_none().flex().gap(px(self.gap)).children(tiles);
            self.add(row.into_any_element());
        }
    }

    fn add(&mut self, line: AnyElement) {
        self.grid.extend([line]);
    }
}

#[cfg(all(test, feature = "capture"))]
mod tests {
    use super::*;
    use gpui::{Context, InteractiveElement as _, Render, Window};

    struct Grid {
        width: f32,
        tile: f32,
        gap: f32,
        columns: usize,
    }

    impl Render for Grid {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let tiles = (0..self.columns * 2).map(|index| {
                div()
                    .w(px(self.tile))
                    .h(px(20.))
                    .debug_selector(move || format!("tile-{index}"))
            });
            div().child(tile_rows(self.columns, self.gap, tiles).w(px(self.width)))
        }
    }

    /// The boxes their tiles fill to the last pixel: server tag badges, badge directory, platform icons, Go Live
    /// cards, announcement cards, GIF categories and the servers of a closed folder.
    #[gpui::test]
    fn a_full_row_stays_one_row_at_every_scale(cx: &mut gpui::TestAppContext) {
        for (width, tile, gap, columns) in [
            (352., 64., 8., 5),
            (216., 48., 8., 4),
            (324., 36., 12., 7),
            (894., 439., 16., 2),
            (620., 304., 12., 2),
            (472., 230., 12., 2),
            (40., 19., 2., 2),
        ] {
            assert_eq!(columns_in(width, tile, gap), columns);
            let (_, cx) = cx.add_window_view(|_, _| Grid {
                width,
                tile,
                gap,
                columns,
            });
            let window = cx.update(|window, _| window.window_handle());
            for scale in [
                0.8, 0.8375, 0.9, 1., 1.1, 1.2, 1.25, 1.35, 1.375, 1.4, 1.575, 1.6, 1.875, 2.2,
            ] {
                cx.simulate_window_scale_factor_change(window, scale);
                cx.run_until_parked();
                let bounds: Vec<_> = (0..columns * 2)
                    .map(|index| {
                        let name: &'static str = format!("tile-{index}").leak();
                        cx.debug_bounds(name).expect("a tile")
                    })
                    .collect();
                for row in bounds.chunks(columns) {
                    assert!(row.iter().all(|tile| tile.top() == row[0].top()));
                    assert!(row.windows(2).all(|two| two[0].right() < two[1].left()));
                    let end = f32::from(row[columns - 1].right());
                    assert!(end <= width + 1. / scale, "{width} at {scale}: {end}");
                }
                assert!(bounds[0].bottom() < bounds[columns].top());
                assert_eq!(bounds[0].left(), bounds[columns].left());
            }
        }
    }

    /// At 175 % every second line of 22px text lies exactly between two pixels. Wherever its page is scrolled to, it
    /// takes the same pixel against the first line, or the text shakes while it scrolls.
    #[gpui::test]
    fn a_line_between_two_pixels_keeps_its_place_while_scrolling(cx: &mut gpui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Grid {
            width: 352.,
            tile: 64.,
            gap: 8.,
            columns: 5,
        });
        let window = cx.update(|window, _| window.window_handle());
        for scale in [1.25_f32, 1.375, 1.5, 1.75] {
            cx.simulate_window_scale_factor_change(window, scale);
            cx.run_until_parked();
            cx.update(|window, _| {
                for line in 0..12 {
                    let place = |row: u32| {
                        let top = px(row as f32 / scale) + px(22.) * line as f32;
                        (f32::from(window.pixel_snap(top)) * scale).round() as i64 - i64::from(row)
                    };
                    let first = place(0);
                    for row in 1..1400 {
                        assert_eq!(place(row), first, "line {line} at {scale}, row {row}");
                    }
                }
            });
        }
    }

    #[test]
    fn as_many_columns_as_fit() {
        assert_eq!(columns_in(351., 64., 8.), 4);
        assert_eq!(columns_in(10., 64., 8.), 1);
        // The trait tiles of Checkpoint at the smallest and the largest picker.
        assert_eq!(columns_in(248., 72., 16.), 3);
        assert_eq!(columns_in(424., 72., 16.), 5);
    }
}
