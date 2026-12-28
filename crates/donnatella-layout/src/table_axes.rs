//! Map a logical table grid rectangle to physical coordinates.
//!
//! Track sizing and border conflict resolution must use the same axes before
//! vertical table layout can use this mapping for final placement.

use crate::box_tree::WritingMode;

#[derive(Clone, Copy)]
pub(crate) struct TableAxes {
    writing_mode: WritingMode,
    direction_rtl: bool,
}

impl TableAxes {
    pub(crate) fn new(writing_mode: WritingMode, direction_rtl: bool) -> Self {
        Self { writing_mode, direction_rtl }
    }

    /// Map [inline offset, block offset, inline size, block size] within the
    /// grid's logical extents to [x, y, width, height]. The origin is the
    /// physical top-left of the grid's track area.
    pub(crate) fn rect(
        self,
        origin: [f64; 2],
        grid: [f64; 2],
        logical: [f64; 4],
    ) -> [f64; 4] {
        let [inline, block, inline_size, block_size] = logical;
        let reverse_inline = self.direction_rtl ^ (self.writing_mode == WritingMode::SidewaysLr);
        let inline = if reverse_inline { grid[0] - inline - inline_size } else { inline };
        let reverse_block = matches!(self.writing_mode, WritingMode::VerticalRl | WritingMode::SidewaysRl);
        let block = if reverse_block { grid[1] - block - block_size } else { block };
        if self.writing_mode.is_vertical() {
            [origin[0] + block, origin[1] + inline, block_size, inline_size]
        } else {
            [origin[0] + inline, origin[1] + block, inline_size, block_size]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_grid_rectangles_follow_writing_mode_and_direction() {
        let origin = [10.0, 20.0];
        let grid = [90.0, 80.0];
        // A cell spanning two inline tracks and one block track.
        let logical = [0.0, 20.0, 60.0, 20.0];
        let cases = [
            (WritingMode::HorizontalTb, false, [10.0, 40.0, 60.0, 20.0]),
            (WritingMode::HorizontalTb, true, [40.0, 40.0, 60.0, 20.0]),
            (WritingMode::VerticalRl, false, [50.0, 20.0, 20.0, 60.0]),
            (WritingMode::VerticalRl, true, [50.0, 50.0, 20.0, 60.0]),
            (WritingMode::VerticalLr, false, [30.0, 20.0, 20.0, 60.0]),
            (WritingMode::VerticalLr, true, [30.0, 50.0, 20.0, 60.0]),
            (WritingMode::SidewaysRl, false, [50.0, 20.0, 20.0, 60.0]),
            (WritingMode::SidewaysLr, false, [30.0, 50.0, 20.0, 60.0]),
            (WritingMode::SidewaysLr, true, [30.0, 20.0, 20.0, 60.0]),
        ];
        for (mode, rtl, expected) in cases {
            assert_eq!(TableAxes::new(mode, rtl).rect(origin, grid, logical), expected, "{mode:?} rtl={rtl}");
        }
    }
}
