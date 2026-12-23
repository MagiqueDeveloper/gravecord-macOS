//! Which rows of the member list are built. The list's rows have fixed heights, so the rows far above and below the
//! visible part are left out and stood in for by spacers of their exact total height: the layout is the same, and a
//! server with thousands of loaded members costs a screenful of rows per frame instead of all of them.

use gpui::ScrollHandle;
use std::ops::Range;

/// Rows built beyond each edge of the visible part, so a wheel turn never shows a spacer.
const OVERSCAN: usize = 8;

#[derive(Default)]
pub(super) struct State {
    /// The scroll position of the list, read back to know which rows are in view.
    pub scroll: ScrollHandle,
    /// The guild, channel, scroll offset and height the member list ranges were last looked at for.
    pub seen: Option<(u64, u64, f32, f32)>,
    /// The pending range request (289287 `updateSubscription`, debounced by 50 ms); dropping it cancels it.
    pub due: Option<gpui::Task<()>>,
    /// Capture only (`members sim`): the stand-in gateway that answers this guild's member list subscriptions.
    #[cfg(feature = "capture")]
    pub sim: Option<dc_state::member_list_sim::MemberListSim>,
}

/// The member list's row height in the official range maths (289287 `rowHeight: 42`).
pub(super) const OFFICIAL_ROW: f32 = 42.;

/// The rows' heights in order. A server's list has a slot for everyone online, nearly all of them of one height and
/// not even sent, so only the rows of another height are kept: what a frame asks costs the rows that were sent, not
/// the size of the server.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct RowHeights {
    len: usize,
    usual: f32,
    others: Vec<Other>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Other {
    index: usize,
    height: f32,
    /// What this row and the others before it add to the height of as many usual rows.
    extra: f32,
}

impl RowHeights {
    /// `len` rows of the height `usual`, except `others`: rows by index, in ascending order.
    pub(super) fn new(
        len: usize,
        usual: f32,
        others: impl IntoIterator<Item = (usize, f32)>,
    ) -> Self {
        let mut extra = 0.;
        let others = others
            .into_iter()
            .filter(|&(index, height)| index < len && height != usual)
            .map(|(index, height)| {
                extra += height - usual;
                Other {
                    index,
                    height,
                    extra,
                }
            })
            .collect();
        Self { len, usual, others }
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn get(&self, index: usize) -> f32 {
        match self.others.binary_search_by_key(&index, |other| other.index) {
            Ok(found) => self.others[found].height,
            Err(_) => self.usual,
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = f32> + '_ {
        (0..self.len).map(|index| self.get(index))
    }

    /// The height of the first `count` rows together.
    pub(super) fn above(&self, count: usize) -> f32 {
        let before = self.others.partition_point(|other| other.index < count);
        let extra = before
            .checked_sub(1)
            .map_or(0., |last| self.others[last].extra);
        count as f32 * self.usual + extra
    }

    pub(super) fn total(&self) -> f32 {
        self.above(self.len)
    }

    /// The heights of these rows alone, in this order.
    pub(super) fn only(&self, rows: &[usize]) -> Self {
        Self::new(
            rows.len(),
            self.usual,
            rows.iter().map(|&row| self.get(row)).enumerate(),
        )
    }

    /// The first of `0..len` that `reached` holds for, or `len`. It has to hold for every row after that one too.
    fn first_row(&self, reached: impl Fn(usize) -> bool) -> usize {
        let (mut low, mut high) = (0, self.len);
        while low < high {
            let middle = low + (high - low) / 2;
            if reached(middle) {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        low
    }
}

/// Where `pixels` down the rows falls in rows of the official 42px: the row it lands in plus the part of it, so the
/// ranges follow the rows drawn even where a row with an activity line is taller.
pub(super) fn official_offset(heights: &RowHeights, pixels: f32) -> f32 {
    let index = heights.first_row(|index| pixels < heights.above(index + 1));
    if index < heights.len() {
        let into = (pixels - heights.above(index)) / heights.get(index);
        return (index as f32 + into) * OFFICIAL_ROW;
    }
    heights.len() as f32 * OFFICIAL_ROW + (pixels - heights.total()).max(0.)
}

/// The rows to build: those meeting the part of the list that is on screen, plus the overscan.
///
/// `heights` are the rows' heights in order, `scrolled` how far the list is scrolled (the content above the window),
/// `view` the height of the window, and `before` the height of what sits above the first row (the inventory section).
pub(super) fn visible(
    heights: &RowHeights,
    scrolled: f32,
    view: f32,
    before: f32,
) -> Range<usize> {
    let top = scrolled - before;
    let bottom = top + view;
    let mut start = heights.first_row(|index| heights.above(index + 1) > top);
    let end = heights.first_row(|index| heights.above(index) >= bottom);
    if start == heights.len() {
        // Scrolled past every row, or the list is empty: the last rows are the nearest to what is in view.
        start = heights.len().saturating_sub(1);
    }
    start.saturating_sub(OVERSCAN)..(end + OVERSCAN).min(heights.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(heights: &[f32]) -> RowHeights {
        RowHeights::new(heights.len(), 42., heights.iter().copied().enumerate())
    }

    #[test]
    fn offsets_count_in_official_rows() {
        assert_eq!(official_offset(&rows(&[42.; 10]), 84.), 84.);
        // Two 44px rows above: 100px is 12px into the third row.
        let taller = rows(&[44., 44., 42.]);
        assert!((official_offset(&taller, 100.) - (2. + 12. / 42.) * 42.).abs() < 1e-3);
        assert_eq!(official_offset(&rows(&[42.; 2]), 200.), 84. + 116.);
    }

    #[test]
    fn a_large_server_keeps_only_the_rows_of_another_height() {
        // 84000 people online, two headers and one activity line among the rows sent.
        let heights = RowHeights::new(84_002, 42., [(0, 38.), (1, 42.), (2, 44.), (900, 38.)]);
        assert_eq!(heights.others.len(), 3);
        assert_eq!(heights.total(), 84_002. * 42. - 6.);
        assert_eq!(heights.above(3), 38. + 42. + 44.);
        assert_eq!((heights.get(2), heights.get(3)), (44., 42.));
        assert_eq!(heights.only(&[2, 3, 900]), rows(&[44., 42., 38.]));
    }

    #[test]
    fn positions_match_a_walk_over_every_row() {
        let dense: Vec<f32> = (0..400)
            .map(|index| match index % 37 {
                0 => 0.,
                5 | 6 => 44.,
                9 => 38.,
                _ => 42.,
            })
            .collect();
        let heights = rows(&dense);
        assert_eq!(heights.iter().collect::<Vec<_>>(), dense);
        for step in 0..900 {
            let pixels = step as f32 * 19.;
            let mut at = 0.;
            let walked = dense
                .iter()
                .position(|height| {
                    at += height;
                    pixels < at
                })
                .unwrap_or(dense.len());
            let row = heights.first_row(|index| pixels < heights.above(index + 1));
            assert_eq!(row, walked, "{pixels}px");
            assert_eq!(heights.above(row), dense[..row].iter().sum::<f32>());
        }
    }

    #[test]
    fn a_short_list_is_built_whole() {
        assert_eq!(visible(&rows(&[42.; 5]), 0., 600., 0.), 0..5);
        assert_eq!(visible(&rows(&[]), 0., 600., 0.), 0..0);
    }

    #[test]
    fn a_long_list_builds_the_window_and_the_overscan() {
        let heights = rows(&[40.; 1000]);
        // 4000px down: row 100 is the first in view; 600px of window shows rows 100..115.
        let range = visible(&heights, 4000., 600., 0.);
        assert_eq!(range, 92..123);
        // At the top the overscan stays inside the list.
        assert_eq!(visible(&heights, 0., 600., 0.), 0..23);
    }

    #[test]
    fn what_sits_above_the_rows_moves_the_window_up() {
        let heights = rows(&[40.; 1000]);
        assert_eq!(visible(&heights, 4000., 600., 400.), 82..113);
    }

    #[test]
    fn scrolled_past_the_end_keeps_the_last_rows() {
        let heights = rows(&[40.; 20]);
        let range = visible(&heights, 99999., 600., 0.);
        assert_eq!(range.end, 20);
        assert!(range.start >= 11);
    }
}
