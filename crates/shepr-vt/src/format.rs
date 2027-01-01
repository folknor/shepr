//! Selection text over retained screen rows.

use super::*;

impl Terminal {
    /// Inclusive selection in reading order. Both rows must still exist.
    /// Selection endpoints clamp to the right margin, unlike a hyperlink hit.
    /// Only the last physical row of a logical line loses trailing empty cells.
    /// Earlier soft wraps keep every space, even when the final row is blank.
    pub fn selection_text(
        &self,
        start: Point<ScreenRow>,
        end: Point<ScreenRow>,
    ) -> Result<String, ReadError> {
        let mut text = self.selection_chunk(start, end, usize::MAX)?;
        text.truncate(text.trim_end_matches('\n').len());
        Ok(text)
    }

    /// Read at most `rows` physical rows toward the real inclusive endpoint.
    /// A chunk ending mid-selection keeps its final hard break or soft-wrap
    /// spaces. Only trailing hard breaks of the assembled text are discarded.
    pub fn selection_chunk(
        &self,
        mut start: Point<ScreenRow>,
        mut end: Point<ScreenRow>,
        rows: usize,
    ) -> Result<String, ReadError> {
        if start.row.0 >= self.total_rows() || end.row.0 >= self.total_rows() {
            return Err(ReadError::RowNotRetained);
        }
        let last = self
            .cols()
            .checked_sub(1)
            .ok_or(ReadError::RowNotRetained)?;
        start.col = start.col.min(last);
        end.col = end.col.min(last);
        let mut out = String::new();
        if start > end {
            return Ok(out);
        }

        for y in (start.row.0..=end.row.0).take(rows) {
            let row = self
                .screen_text_row(ScreenRow(y))
                .ok_or(ReadError::RowNotRetained)?;
            let mut first = if y == start.row.0 { start.col } else { 0 };
            let final_row = y == end.row.0;
            let through = if final_row { end.col } else { last };
            // Selecting just the second column still selects the whole glyph.
            if first > 0 && cell_wide(&row.cells[usize::from(first)]) == CellWide::SpacerTail {
                first -= 1;
            }
            let mut keep = out.len();
            for (_, wide, text) in row
                .cells()
                .take(usize::from(through) + 1)
                .skip(usize::from(first))
            {
                if wide.is_spacer() {
                    continue;
                }
                text.append_to(&mut out);
                if !matches!(text, CellText::Empty) {
                    keep = out.len();
                }
            }
            if row.wrap.soft_wrapped && !final_row {
                continue;
            }
            out.truncate(keep);
            if !final_row {
                out.push('\n');
            }
        }
        Ok(out)
    }
}
