//! The screen: moving the cursor, scrolling, clearing, inserting and
//! deleting, resizing, and dumping it to the printer.
//!
//! Coordinates that come from a program are `i64` and clamped here, as st
//! does with `LIMIT`.

use super::{Attr, Cell, Charset, Cursor, Host, Mode, Scroll, Term};

/// Most moves kept between draws; past that everything is drawn again.
const MAX_SCROLLS: usize = 16;

/// DEC special graphics, 0x41–0x7e. The table is rxvt's, by way of st.
#[rustfmt::skip]
const VT100_0: [Option<char>; 62] = {
    const N: Option<char> = None;
    [
        Some('↑'), Some('↓'), Some('→'), Some('←'), Some('█'), Some('▚'), Some('☃'), // A - G
        N, N, N, N, N, N, N, N, // H - O
        N, N, N, N, N, N, N, N, // P - W
        N, N, N, N, N, N, N, Some(' '), // X - _
        Some('◆'), Some('▒'), Some('␉'), Some('␌'), Some('␍'), Some('␊'), Some('°'), Some('±'), // ` - g
        Some('␤'), Some('␋'), Some('┘'), Some('┐'), Some('┌'), Some('└'), Some('┼'), Some('⎺'), // h - o
        Some('⎻'), Some('─'), Some('⎼'), Some('⎽'), Some('├'), Some('┤'), Some('┴'), Some('┬'), // p - w
        Some('│'), Some('≤'), Some('≥'), Some('π'), Some('≠'), Some('£'), Some('·'), // x - ~
    ]
};

impl Term {
    /// st's `tresize`, with reflow: the main screen's lines are rewrapped
    /// to the new width, and what no longer fits above the cursor goes into
    /// history. The alternate screen is cut or padded, as st, since its
    /// program redraws it.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        if cols < 1 || rows < 1 {
            eprintln!("rsterm: can't resize to {cols}x{rows}");
            return;
        }
        // Its lines are about to move.
        self.selection_clear();
        self.view = 0;
        self.reflow_main(cols, rows);

        // The alternate screen slides up to keep its cursor on it.
        let alt_active = self.alt_screen();
        let alt_y = if alt_active { self.c.y } else { 0 };
        let alt = if alt_active {
            &mut self.screen
        } else {
            &mut self.alt
        };
        alt.drain(..(alt_y + 1).saturating_sub(rows).min(alt.len()));
        alt.resize_with(rows, Vec::new);
        for row in alt.iter_mut() {
            row.resize(cols, Cell::default());
        }
        if alt_active {
            self.c.y = self.c.y.min(rows - 1);
            self.c.wrap_next = false;
        }
        self.c.x = self.c.x.min(cols - 1);
        self.dirty.clear();
        self.dirty.resize(rows, true);
        self.scrolls.clear();

        if cols > self.cols {
            // Carry the tab stops on from the last one.
            let last = self.tabs.iter().rposition(|&t| t).unwrap_or(0);
            self.tabs.resize(cols, false);
            let tab = self.settings.tab_spaces;
            for x in (last + tab..cols).step_by(tab) {
                self.tabs[x] = true;
            }
        } else {
            self.tabs.truncate(cols);
        }

        self.cols = cols;
        self.rows = rows;
        self.set_scroll(0, rows as i64 - 1);
    }

    /// st's `treset`: the state at startup, and after RIS.
    pub(super) fn reset(&mut self) {
        self.c = Cursor::default();
        self.tabs.fill(false);
        let tab = self.settings.tab_spaces;
        for x in (tab..self.cols).step_by(tab) {
            self.tabs[x] = true;
        }
        self.top = 0;
        self.bot = self.rows - 1;
        self.mode = Mode::WRAP | Mode::UTF8;
        self.trantbl = [Charset::Usa; 4];
        self.charset = 0;

        for _ in 0..2 {
            self.move_to(0, 0);
            self.cursor_save();
            self.clear_region(0, 0, self.cols as i64 - 1, self.rows as i64 - 1);
            self.swap_screen();
        }
    }

    /// Marks screen rows `top..=bot` to be drawn again, where they are in
    /// the view.
    pub(super) fn set_dirty(&mut self, top: i64, bot: i64) {
        let view = self.view as i64;
        self.dirty_view(top + view, bot + view);
    }

    /// Marks view rows `top..=bot` to be drawn again; those off the view
    /// are left out.
    pub(super) fn dirty_view(&mut self, top: i64, bot: i64) {
        let last = self.rows as i64 - 1;
        if self.rows == 0 || bot < 0 || top > last {
            return;
        }
        for y in top.max(0)..=bot.min(last) {
            self.dirty[y as usize] = true;
        }
    }

    /// View rows `top..=bot` moved up `n`, or down `-n`: their dirty marks
    /// go with them, the rows coming in are marked, and the move is kept
    /// for the frontend to make on what it drew.
    pub(super) fn move_rows(&mut self, top: usize, bot: usize, n: isize) {
        let height = bot - top + 1;
        let shift = n.unsigned_abs();
        if shift == 0 {
            return;
        }
        if shift >= height {
            // Nothing drawn stays in view.
            self.dirty_view(top as i64, bot as i64);
            return;
        }
        let marks = &mut self.dirty[top..=bot];
        if n > 0 {
            marks.rotate_left(shift);
            marks[height - shift..].fill(true);
        } else {
            marks.rotate_right(shift);
            marks[..shift].fill(true);
        }
        // Another move the same way over the same rows adds to the last.
        if let Some(s) = self.scrolls.last_mut()
            && (s.top, s.bot) == (top, bot)
            && s.n.signum() == n.signum()
        {
            s.n += n;
            if s.n.unsigned_abs() >= height {
                self.scrolls.pop();
            }
        } else if self.scrolls.len() >= MAX_SCROLLS {
            self.redraw();
        } else {
            self.scrolls.push(Scroll { top, bot, n });
        }
    }

    /// Screen rows `top..=bot` were rotated up `n`, or down `-n`. Moving
    /// what's drawn only works when nothing on them is drawn by its line
    /// number rather than its content: with the view scrolled back, a
    /// selection on this screen or a hovered URL, they're drawn again.
    pub(super) fn screen_rows_moved(&mut self, top: usize, bot: usize, n: isize) {
        if self.view == 0 && !self.sel_on_screen() && self.hover.is_none() {
            self.move_rows(top, bot, n);
        } else {
            self.redraw();
        }
    }

    /// st's `tmoveto`.
    pub(super) fn move_to(&mut self, x: i64, y: i64) {
        let (miny, maxy) = if self.c.origin {
            (self.top, self.bot)
        } else {
            (0, self.rows - 1)
        };
        self.c.wrap_next = false;
        self.c.x = x.clamp(0, self.cols as i64 - 1) as usize;
        self.c.y = y.clamp(miny as i64, maxy as i64) as usize;
    }

    /// st's `tmoveato`: an absolute move, which origin mode makes relative
    /// to the scroll region.
    pub(super) fn move_abs(&mut self, x: i64, y: i64) {
        let top = if self.c.origin { self.top } else { 0 };
        self.move_to(x, y + top as i64);
    }

    /// st's `tsetchar`: writes `u` with `pen`'s attributes, translated
    /// through the charset, and breaks up any wide character it lands on.
    pub(super) fn set_char(&mut self, mut u: char, pen: Cell, x: usize, y: usize) {
        if self.trantbl[self.charset] == Charset::Graphic0
            && let Some(Some(g)) = (u as usize).checked_sub(0x41).and_then(|i| VT100_0.get(i))
        {
            u = *g;
        }
        let row = &mut self.screen[y];
        if row[x].attr.contains(Attr::WIDE) {
            if x + 1 < self.cols {
                row[x + 1].c = ' ';
                row[x + 1].attr.remove(Attr::WDUMMY);
            }
        } else if row[x].attr.contains(Attr::WDUMMY) && x > 0 {
            row[x - 1].c = ' ';
            row[x - 1].attr.remove(Attr::WIDE);
        }
        row[x] = Cell { c: u, ..pen };
        // Every character comes through here: no more than a store.
        if let Some(dirty) = self.dirty.get_mut(y + self.view) {
            *dirty = true;
        }
    }

    /// st's `tclearregion`: blanks in the current colors, unlinked. The
    /// corners can come in any order and are clamped to the screen.
    pub(super) fn clear_region(&mut self, x1: i64, y1: i64, x2: i64, y2: i64) {
        let (x1, x2) = (x1.min(x2), x1.max(x2));
        let (y1, y2) = (y1.min(y2), y1.max(y2));
        let clamp = |v: i64, n: usize| v.clamp(0, n as i64 - 1) as usize;
        let (x1, x2) = (clamp(x1, self.cols), clamp(x2, self.cols));
        let (y1, y2) = (clamp(y1, self.rows), clamp(y2, self.rows));
        let blank = Cell {
            c: ' ',
            attr: Attr::empty(),
            link: 0,
            ..self.c.pen
        };
        self.set_dirty(y1 as i64, y2 as i64);
        for y in y1..=y2 {
            // Break up any wide character cut in half at either edge.
            if x1 > 0 && self.screen[y][x1].attr.contains(Attr::WDUMMY) {
                self.screen[y][x1 - 1].c = ' ';
                self.screen[y][x1 - 1].attr.remove(Attr::WIDE);
            }
            if x2 + 1 < self.cols && self.screen[y][x2].attr.contains(Attr::WIDE) {
                self.screen[y][x2 + 1].c = ' ';
                self.screen[y][x2 + 1].attr.remove(Attr::WDUMMY);
            }
            for x in x1..=x2 {
                if self.selected_on_screen(x, y) {
                    self.selection_clear();
                }
                self.screen[y][x] = blank;
            }
        }
    }

    /// DCH.
    pub(super) fn delete_char(&mut self, n: i64) {
        let (x, y) = (self.c.x, self.c.y);
        let n = n.clamp(0, (self.cols - x) as i64) as usize;
        if n == 0 {
            return;
        }
        self.screen[y].copy_within(x + n.., x);
        let cols = self.cols as i64;
        self.clear_region(cols - n as i64, y as i64, cols - 1, y as i64);
    }

    /// ICH.
    pub(super) fn insert_blank(&mut self, n: i64) {
        let (x, y) = (self.c.x, self.c.y);
        let n = n.clamp(0, (self.cols - x) as i64) as usize;
        if n == 0 {
            return;
        }
        self.screen[y].copy_within(x..self.cols - n, x + n);
        self.clear_region(x as i64, y as i64, (x + n) as i64 - 1, y as i64);
    }

    /// IL.
    pub(super) fn insert_blank_line(&mut self, n: i64) {
        if (self.top..=self.bot).contains(&self.c.y) {
            self.scroll_down(self.c.y, n);
        }
    }

    /// DL.
    pub(super) fn delete_line(&mut self, n: i64) {
        if (self.top..=self.bot).contains(&self.c.y) {
            self.scroll_up(self.c.y, n, false);
        }
    }

    /// Scrolls rows `orig..=bot` down `n`, blanking the top ones.
    pub(super) fn scroll_down(&mut self, orig: usize, n: i64) {
        let n = n.clamp(0, (self.bot - orig + 1) as i64) as usize;
        if n == 0 {
            return;
        }
        let bot = self.bot as i64;
        self.clear_region(0, bot - n as i64 + 1, self.cols as i64 - 1, bot);
        self.screen[orig..=self.bot].rotate_right(n);
        self.screen_rows_moved(orig, self.bot, -(n as isize));
        self.selection_scroll(orig, n as i64);
    }

    /// Scrolls rows `orig..=bot` up `n`, blanking the bottom ones. With
    /// `to_history`, lines going off the top of the main screen are kept.
    pub(super) fn scroll_up(&mut self, orig: usize, n: i64, to_history: bool) {
        let n = n.clamp(0, (self.bot - orig + 1) as i64) as usize;
        if n == 0 {
            return;
        }
        if to_history && orig == 0 && self.keeps_history() {
            return self.scroll_into_history(n);
        }
        let orig_i = orig as i64;
        self.clear_region(0, orig_i, self.cols as i64 - 1, orig_i + n as i64 - 1);
        self.screen[orig..=self.bot].rotate_left(n);
        self.screen_rows_moved(orig, self.bot, n as isize);
        self.selection_scroll(orig, -(n as i64));
    }

    /// Down a line, scrolling at the bottom of the region; to the first
    /// column if `first_col`.
    pub(super) fn new_line(&mut self, first_col: bool) {
        let mut y = self.c.y;
        if y == self.bot {
            self.scroll_up(self.top, 1, true);
        } else {
            y += 1;
        }
        let x = if first_col { 0 } else { self.c.x };
        self.move_to(x as i64, y as i64);
    }

    /// DECSTBM.
    pub(super) fn set_scroll(&mut self, t: i64, b: i64) {
        let last = self.rows as i64 - 1;
        let (t, b) = (t.clamp(0, last) as usize, b.clamp(0, last) as usize);
        self.top = t.min(b);
        self.bot = t.max(b);
    }

    /// `n` tab stops forward, or back when negative.
    pub(super) fn put_tab(&mut self, n: i64) {
        let mut x = self.c.x;
        if n > 0 {
            for _ in 0..n {
                if x >= self.cols {
                    break;
                }
                x += 1;
                while x < self.cols && !self.tabs[x] {
                    x += 1;
                }
            }
        } else {
            for _ in 0..n.unsigned_abs() {
                if x == 0 {
                    break;
                }
                x -= 1;
                while x > 0 && !self.tabs[x] {
                    x -= 1;
                }
            }
        }
        self.c.x = x.min(self.cols - 1);
    }

    fn alt_index(&self) -> usize {
        self.mode.contains(Mode::ALTSCREEN) as usize
    }

    /// DECSC: per screen, as xterm.
    pub(super) fn cursor_save(&mut self) {
        self.saved[self.alt_index()] = self.c;
    }

    /// DECRC.
    pub(super) fn cursor_load(&mut self) {
        let c = self.saved[self.alt_index()];
        self.c = c;
        self.move_to(c.x as i64, c.y as i64);
    }

    pub(super) fn swap_screen(&mut self) {
        std::mem::swap(&mut self.screen, &mut self.alt);
        self.mode.toggle(Mode::ALTSCREEN);
        // The alternate screen has no history to look back on.
        self.view = 0;
        self.redraw();
    }

    pub fn alt_screen(&self) -> bool {
        self.mode.contains(Mode::ALTSCREEN)
    }

    /// DECALN: the screen full of `E`s.
    pub(super) fn decaln(&mut self) {
        for y in 0..self.rows {
            for x in 0..self.cols {
                self.set_char('E', self.c.pen, x, y);
            }
        }
    }

    /// st's `tlinelen`: screen row `y` without trailing blanks, unless it
    /// wraps.
    pub(super) fn line_len(&self, y: usize) -> usize {
        row_len(&self.screen[y])
    }

    /// Prints row `y`, without trailing blanks.
    pub(super) fn dump_line(&self, y: usize, host: &mut dyn Host) {
        let mut buf = [0; 4];
        for cell in &self.screen[y][..self.line_len(y)] {
            if !cell.attr.contains(Attr::WDUMMY) {
                host.print(cell.c.encode_utf8(&mut buf).as_bytes());
            }
        }
        host.print(b"\n");
    }

    /// MC 0 and the `print_screen` shortcut.
    pub(super) fn dump(&self, host: &mut dyn Host) {
        for y in 0..self.rows {
            self.dump_line(y, host);
        }
    }

    /// MC 2 and the `print_selection` shortcut.
    pub(super) fn dump_selection(&self, host: &mut dyn Host) {
        if let Some(text) = self.selection_text() {
            host.print(text.as_bytes());
        }
    }
}

/// st's `tlinelen` for any row: its length without trailing blanks, or all
/// of it if it wraps.
pub(super) fn row_len(row: &[Cell]) -> usize {
    if row.last().is_some_and(|c| c.attr.contains(Attr::WRAP)) {
        return row.len();
    }
    row.iter().rposition(|c| c.c != ' ').map_or(0, |i| i + 1)
}
