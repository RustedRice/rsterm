//! Rewrapping rows to a new width: rows are joined back into lines at their
//! `WRAP` marks and split again, as with st's scrollback-reflow patch.

use super::{Attr, Cell, Color, DEFAULT_BG};

/// Rewraps `rows`, which carry st's `WRAP` marks, to `cols` cells.
///
/// `points` are `(row, col)` cells in `rows` to follow, such as the cursor;
/// each comes back as where its cell went. A point past the end of its
/// line still gets a cell: the line is padded out to it. Points past the
/// last row are left alone.
pub(super) fn reflow(
    rows: impl IntoIterator<Item = Vec<Cell>>,
    cols: usize,
    points: &mut [(usize, usize)],
) -> Vec<Vec<Cell>> {
    assert!(cols > 0, "rewrap to no columns");
    let mut out = Vec::new();
    let mut line: Vec<Cell> = Vec::new();
    // The points in `line`: which one, and its offset into the line.
    let mut pending: Vec<(usize, usize)> = Vec::new();
    // Where the points were: `points` gets where they go as it goes.
    let from = points.to_vec();
    for (y, mut row) in rows.into_iter().enumerate() {
        if row.iter().any(|c| c.img != 0) {
            // An image's tiles stay in their columns: its rows are cut or
            // padded, never rewrapped, and end the line running into them.
            if !line.is_empty() || !pending.is_empty() {
                split(&mut out, &mut line, &mut pending, points, cols);
            }
            for (i, &(py, px)) in from.iter().enumerate() {
                if py == y {
                    points[i] = (out.len(), px.min(cols - 1));
                }
            }
            if row.len() != cols
                && let Some(last) = row.last_mut()
            {
                last.attr.remove(Attr::WRAP);
            }
            row.resize(cols, Cell::default());
            out.push(row);
            continue;
        }
        for (i, &(py, px)) in from.iter().enumerate() {
            if py == y {
                pending.push((i, line.len() + px));
            }
        }
        let wraps = row.last().is_some_and(|c| c.attr.contains(Attr::WRAP));
        if let Some(last) = row.last_mut() {
            last.attr.remove(Attr::WRAP);
        }
        line.append(&mut row);
        if !wraps {
            split(&mut out, &mut line, &mut pending, points, cols);
        }
    }
    if !line.is_empty() || !pending.is_empty() {
        split(&mut out, &mut line, &mut pending, points, cols);
    }
    out
}

/// A blank that's only there because the row was cleared: trailing ones
/// are dropped rather than wrapped.
fn is_blank(c: &Cell) -> bool {
    c.c == ' ' && c.attr.is_empty() && c.bg == Color::Index(DEFAULT_BG) && c.img == 0
}

/// Splits one line into rows of `cols` onto `out`, emptying `line` and
/// placing its `pending` points.
fn split(
    out: &mut Vec<Vec<Cell>>,
    line: &mut Vec<Cell>,
    pending: &mut Vec<(usize, usize)>,
    points: &mut [(usize, usize)],
    cols: usize,
) {
    let need = pending.iter().map(|&(_, off)| off + 1).max().unwrap_or(0);
    while line.len() > need && line.last().is_some_and(is_blank) {
        line.pop();
    }
    if line.len() < need {
        line.resize(need, Cell::default());
    }

    let mut row: Vec<Cell> = Vec::with_capacity(cols);
    let mut place = |off: usize, x: usize, y: usize| {
        for &(i, o) in pending.iter() {
            if o == off {
                points[i] = (y, x);
            }
        }
    };
    let mut i = 0;
    while i < line.len() {
        let mut cell = line[i];
        let has_dummy = line
            .get(i + 1)
            .is_some_and(|c| c.attr.contains(Attr::WDUMMY));
        let mut width = 1;
        if cell.attr.contains(Attr::WIDE) {
            if cols < 2 {
                // It can't fit anywhere.
                cell = Cell {
                    c: ' ',
                    attr: cell.attr - Attr::WIDE,
                    ..cell
                };
            } else {
                width = 2;
            }
        }
        if row.len() + width > cols {
            // As st prints them: a wide character that doesn't fit goes to
            // the next row, and the gap it leaves isn't a wrap.
            let wrap = width == 1;
            row.resize(cols, Cell::default());
            if wrap {
                row[cols - 1].attr.insert(Attr::WRAP);
            }
            out.push(std::mem::replace(&mut row, Vec::with_capacity(cols)));
        }
        place(i, row.len(), out.len());
        row.push(cell);
        i += 1;
        if has_dummy && cell.attr.contains(Attr::WIDE) {
            place(i, row.len(), out.len());
            row.push(line[i]);
            i += 1;
        } else if has_dummy {
            // The wide character became a blank: its other half goes.
            place(i, row.len() - 1, out.len());
            i += 1;
        }
    }
    row.resize(cols, Cell::default());
    out.push(row);
    line.clear();
    pending.clear();
}
