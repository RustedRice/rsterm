//! History: the lines that went off the top of the main screen, the view
//! that scrolls back through them, and rewrapping both on resize.
//!
//! Lines are numbered for the selection: the main screen's first row is
//! `hist_total`, history counts down from it. On the alternate screen,
//! which has no history, a line's number is its row.

use super::reflow::reflow;
use super::{Attr, Cell, Term};

impl Term {
    /// The number of the first line on the screen.
    pub(super) fn screen_top(&self) -> i64 {
        if self.alt_screen() {
            0
        } else {
            self.hist_total
        }
    }

    /// The number of the line at the top of the view.
    pub(super) fn view_top(&self) -> i64 {
        self.screen_top() - self.view as i64
    }

    /// Line `n`, from history or the screen; `None` if there's no such line.
    pub(super) fn line(&self, n: i64) -> Option<&[Cell]> {
        let y = n - self.screen_top();
        if y >= 0 {
            return self.screen.get(y as usize).map(Vec::as_slice);
        }
        if self.alt_screen() {
            return None;
        }
        let i = self.hist.len() as i64 + y;
        usize::try_from(i)
            .ok()
            .and_then(|i| self.hist.get(i))
            .map(Vec::as_slice)
    }

    /// Lines scrolling off the top of the screen go into history.
    pub(super) fn keeps_history(&self) -> bool {
        !self.alt_screen() && self.settings.scrollback_lines > 0
    }

    /// `scroll_up` from the top of the main screen: the top `n` rows go
    /// into history, the rest of the region moves up and blanks come in
    /// at its bottom. Lines keep their numbers, so the selection stays.
    pub(super) fn scroll_into_history(&mut self, n: usize) {
        let bot = self.bot;
        // Rows under the region don't move, so their numbers change.
        if self.sel_below(self.hist_total + bot as i64) {
            self.selection_clear();
        }
        let cap = self.settings.scrollback_lines;
        for y in 0..n {
            // Reuse the oldest line's cells once history is full.
            let spare = if self.hist.len() >= cap {
                self.hist.pop_front()
            } else {
                None
            };
            let spare = spare.unwrap_or_else(|| vec![Cell::default(); self.cols]);
            let row = std::mem::replace(&mut self.screen[y], spare);
            self.hist.push_back(row);
        }
        self.hist_total += n as i64;
        self.screen[..=bot].rotate_left(n);
        if self.view > 0 {
            // Scrolled back: stay on the same lines, as far as history goes.
            self.view = (self.view + n).min(self.hist.len());
            self.redraw();
        } else {
            self.screen_rows_moved(0, bot, n as isize);
        }
        // After the move, so what this marks is where the rows went.
        let oldest = self.hist_total - self.hist.len() as i64;
        if self.sel_above(oldest) {
            self.selection_clear();
        }
        let cols = self.cols as i64;
        self.clear_region(0, (bot + 1 - n) as i64, cols - 1, bot as i64);
    }

    /// The view is scrolled back into history.
    pub fn scrolled(&self) -> bool {
        self.view > 0
    }

    /// Scrolls the view `n` lines back into history, or forward when `n`
    /// is negative, as far as there is to go.
    pub fn scroll_view(&mut self, n: i64) {
        let max = if self.alt_screen() {
            0
        } else {
            self.hist.len()
        };
        let view = (self.view as i64).saturating_add(n).clamp(0, max as i64) as usize;
        if view != self.view {
            // Back is down the screen. Lines are drawn by what they hold,
            // or for the selection and URLs by their number, which go
            // along with them, so all of it can be moved.
            let down = view as isize - self.view as isize;
            self.view = view;
            self.move_rows(0, self.rows - 1, -down);
        }
    }

    /// Rewraps the main screen and its history to `cols`, for `resize`. The
    /// screen starts where it did, lower if the cursor would fall off its
    /// bottom; above that is history, and whatever's below the screen's
    /// new bottom is cut. Its cursor and saved cursor go along with it.
    ///
    /// The cursor's line, from its first row on the screen down, is cut or
    /// padded instead, as xterm and st do. That's the line a shell is
    /// editing, and on SIGWINCH it redraws it counting on the rows it drew
    /// at the old width still being there: rewrapped, its cursor-ups would
    /// land on the lines above and wipe them.
    pub(super) fn reflow_main(&mut self, cols: usize, rows: usize) {
        let alt = self.alt_screen();
        let mut kept = std::mem::take(if alt { &mut self.alt } else { &mut self.screen });
        let mut cursor = if alt { self.saved[0] } else { self.c };
        let mut saved = self.saved[0];
        let h = self.hist.len();
        // DECSC's cursor isn't kept on the screen through resizes; DECRC
        // puts it back on.
        let last = (kept.len().max(1) - 1, self.cols.max(1) - 1);
        let saved_at = (h + saved.y.min(last.0), saved.x.min(last.1));

        let mut start = cursor.y;
        while start > 0
            && kept[start - 1]
                .last()
                .is_some_and(|c| c.attr.contains(Attr::WRAP))
        {
            start -= 1;
        }
        let above: Vec<_> = kept.drain(..start).collect();
        let reflowed = h + start;
        let mut points = [(h, 0), (h + cursor.y, cursor.x), saved_at];
        let on_kept = points.map(|p| p.0 >= reflowed);
        let mut lines = reflow(self.hist.drain(..).chain(above), cols, &mut points);
        // Points on the kept rows were left alone: they stay where they were
        // on them.
        let base = lines.len();
        for (p, _) in points.iter_mut().zip(on_kept).filter(|&(_, k)| k) {
            *p = (base + p.0 - reflowed, p.1.min(cols - 1));
        }
        for mut row in kept {
            if cols != self.cols
                && let Some(c) = row.last_mut()
            {
                // The row it ran on to no longer follows on from its edge.
                c.attr.remove(Attr::WRAP);
            }
            row.resize(cols, Cell::default());
            lines.push(row);
        }
        let [(top, _), (cy, cx), (sy, sx)] = points;

        let top = top.max((cy + 1).saturating_sub(rows));
        lines.truncate(top + rows);
        lines.resize_with(top + rows, || vec![Cell::default(); cols]);
        let screen = lines.split_off(top);
        let keep = lines.len().min(self.settings.scrollback_lines);
        self.hist.extend(lines.drain(lines.len() - keep..));
        self.hist_total = self.hist.len() as i64;

        cursor.y = cy - top;
        cursor.x = cx;
        // The cursor waited to wrap at the edge: it goes on after its cell,
        // or keeps waiting if that's still the edge.
        if cursor.wrap_next && cx + 1 < cols {
            cursor.x += 1;
            cursor.wrap_next = false;
        }
        saved.y = sy.saturating_sub(top);
        saved.x = sx;
        saved.wrap_next = false;
        self.saved[0] = saved;
        if alt {
            self.alt = screen;
        } else {
            self.screen = screen;
            self.c = cursor;
        }
    }
}
