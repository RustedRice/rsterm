//! Mouse selection: st's `sel*` functions and `getsel`.
//!
//! Points are kept as line numbers (see `scrollback`), so a selection
//! stays with its text as it scrolls into history, and can be dragged
//! further than a screenful by scrolling the view while selecting.

use super::screen::row_len;
use super::{Attr, Cell, Term};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionKind {
    /// From one point to another, through the lines between.
    #[default]
    Regular,
    Rectangular,
}

/// What a selection grows to cover: a double click selects words, a triple
/// click lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Snap {
    #[default]
    None,
    Word,
    Line,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    /// Not being made: done, or none.
    #[default]
    Idle,
    /// Started with a plain click, not dragged yet.
    Empty,
    /// Being dragged.
    Ready,
}

/// A cell: column and line number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Point {
    x: i64,
    y: i64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Selection {
    state: State,
    kind: SelectionKind,
    snap: Snap,
    /// There is a selection (st: `ob.x != -1`).
    active: bool,
    /// Where it began and ends, as the mouse went...
    ob: Point,
    oe: Point,
    /// ...and in reading order, snapped.
    nb: Point,
    ne: Point,
    /// Made on the alternate screen.
    alt: bool,
}

impl Term {
    /// A button press at `(col, row)` of the view starts a selection.
    pub fn selection_start(&mut self, col: usize, row: usize, snap: Snap) {
        self.selection_clear();
        let p = Point {
            x: col as i64,
            y: self.view_top() + row as i64,
        };
        self.sel = Selection {
            state: if snap == Snap::None {
                State::Empty
            } else {
                State::Ready
            },
            kind: SelectionKind::Regular,
            snap,
            active: true,
            ob: p,
            oe: p,
            nb: p,
            ne: p,
            alt: self.alt_screen(),
        };
        self.selection_normalize();
        self.dirty_lines(self.sel.nb.y, self.sel.ne.y);
    }

    /// Drags the selection's end to `(col, row)` of the view; `done` on
    /// button release.
    pub fn selection_extend(&mut self, col: usize, row: usize, kind: SelectionKind, done: bool) {
        if self.sel.state == State::Idle {
            return;
        }
        if done && self.sel.state == State::Empty {
            self.selection_clear();
            return;
        }
        let old = self.sel;
        self.sel.oe = Point {
            x: col as i64,
            y: self.view_top() + row as i64,
        };
        // As st, normalized with the old kind; the next extend catches up.
        self.selection_normalize();
        self.sel.kind = kind;

        if old.oe != self.sel.oe || old.kind != kind || self.sel.state == State::Empty {
            self.dirty_lines(self.sel.nb.y.min(old.nb.y), self.sel.ne.y.max(old.ne.y));
        }
        self.sel.state = if done { State::Idle } else { State::Ready };
    }

    pub fn selection_clear(&mut self) {
        if !self.sel.active {
            return;
        }
        self.sel.state = State::Idle;
        self.sel.active = false;
        self.dirty_lines(self.sel.nb.y, self.sel.ne.y);
    }

    /// Marks lines `top..=bot` to be drawn again, where they're in view.
    pub(super) fn dirty_lines(&mut self, top: i64, bot: i64) {
        let view_top = self.view_top();
        self.dirty_view(top - view_top, bot - view_top);
    }

    /// The cell at `(x, y)` of the view is selected, so drawn reversed.
    pub fn selected(&self, x: usize, y: usize) -> bool {
        self.selected_line(x, self.view_top() + y as i64)
    }

    /// The cell at `(x, y)` of the screen is selected.
    pub(super) fn selected_on_screen(&self, x: usize, y: usize) -> bool {
        // Asked for every character written: the common case is quick.
        self.sel.active && self.selected_line(x, self.screen_top() + y as i64)
    }

    /// There's a selection on this screen.
    pub(super) fn sel_on_screen(&self) -> bool {
        self.sel.active && self.sel.alt == self.alt_screen()
    }

    /// There's a selection on this screen reaching below line `n`.
    pub(super) fn sel_below(&self, n: i64) -> bool {
        self.sel_on_screen() && self.sel.ne.y > n
    }

    /// There's a selection on this screen reaching above line `n`.
    pub(super) fn sel_above(&self, n: i64) -> bool {
        self.sel_on_screen() && self.sel.nb.y < n
    }

    fn selected_line(&self, x: usize, y: i64) -> bool {
        let sel = &self.sel;
        if sel.state == State::Empty || !sel.active || sel.alt != self.alt_screen() {
            return false;
        }
        let x = x as i64;
        let (nb, ne) = (sel.nb, sel.ne);
        if !(nb.y..=ne.y).contains(&y) {
            return false;
        }
        match sel.kind {
            SelectionKind::Rectangular => (nb.x..=ne.x).contains(&x),
            SelectionKind::Regular => (y != nb.y || x >= nb.x) && (y != ne.y || x <= ne.x),
        }
    }

    /// st's `getsel`: the selected text, wrapped lines joined and each
    /// other line ending in `\n`.
    pub fn selection_text(&self) -> Option<String> {
        let sel = &self.sel;
        // Its line numbers are the other screen's.
        if !sel.active || sel.alt != self.alt_screen() {
            return None;
        }
        let rect = sel.kind == SelectionKind::Rectangular;
        let mut text = String::new();
        for y in sel.nb.y..=sel.ne.y {
            let row = self.line(y).expect("selected lines exist");
            let len = row_len(row) as i64;
            if len == 0 {
                text.push('\n');
                continue;
            }
            let (first, lastx) = if rect {
                (sel.nb.x, sel.ne.x)
            } else {
                (
                    if y == sel.nb.y { sel.nb.x } else { 0 },
                    if y == sel.ne.y {
                        sel.ne.x
                    } else {
                        self.cols as i64 - 1
                    },
                )
            };
            let mut last = lastx.min(len - 1);
            while last >= first && row[last as usize].c == ' ' {
                last -= 1;
            }
            for cell in &row[first as usize..(last + 1).max(first) as usize] {
                if !cell.attr.contains(Attr::WDUMMY) {
                    text.push(cell.c);
                }
            }
            // Copied line ends are always `\n`; pasting turns them into `\r`.
            let wraps = last >= 0 && row[last as usize].attr.contains(Attr::WRAP);
            if (y < sel.ne.y || lastx >= len) && (!wraps || rect) {
                text.push('\n');
            }
        }
        Some(text)
    }

    /// Follows the screen when it scrolls `n` (up when negative) from row
    /// `orig` to the bottom of the region, in place; dropped when that cuts
    /// it.
    pub(super) fn selection_scroll(&mut self, orig: usize, n: i64) {
        if !self.sel.active || self.sel.alt != self.alt_screen() {
            return;
        }
        let first = self.screen_top();
        let (orig, top, bot) = (
            first + orig as i64,
            first + self.top as i64,
            first + self.bot as i64,
        );
        let in_region = |y: i64| (orig..=bot).contains(&y);
        if in_region(self.sel.nb.y) != in_region(self.sel.ne.y) {
            self.selection_clear();
        } else if in_region(self.sel.nb.y) {
            self.sel.ob.y += n;
            self.sel.oe.y += n;
            let on = |y: i64| (top..=bot).contains(&y);
            if on(self.sel.ob.y) && on(self.sel.oe.y) {
                self.selection_normalize();
            } else {
                self.selection_clear();
            }
        }
    }

    /// Sets `nb` and `ne` from `ob` and `oe`: in reading order, snapped,
    /// and for a regular selection out to the end of its last line.
    fn selection_normalize(&mut self) {
        let (ob, oe) = (self.sel.ob, self.sel.oe);
        let (bx, ex) = if self.sel.kind == SelectionKind::Regular && ob.y != oe.y {
            if ob.y < oe.y {
                (ob.x, oe.x)
            } else {
                (oe.x, ob.x)
            }
        } else {
            (ob.x.min(oe.x), ob.x.max(oe.x))
        };
        let mut nb = Point {
            x: bx,
            y: ob.y.min(oe.y),
        };
        let mut ne = Point {
            x: ex,
            y: ob.y.max(oe.y),
        };
        self.snap(&mut nb, -1);
        self.snap(&mut ne, 1);

        // Past the end of a line takes in its line break.
        if self.sel.kind == SelectionKind::Regular {
            nb.x = nb.x.min(self.line_len_at(nb.y) as i64);
            if self.line_len_at(ne.y) as i64 <= ne.x {
                ne.x = self.cols as i64 - 1;
            }
        }
        self.sel.nb = nb;
        self.sel.ne = ne;
    }

    fn line_len_at(&self, y: i64) -> usize {
        self.line(y).map_or(0, row_len)
    }

    /// st's `selsnap`: moves `p` to the start (`dir` -1) or end (+1) of its
    /// word or line, following wrapped lines, into history too.
    fn snap(&self, p: &mut Point, dir: i64) {
        let cols = self.cols as i64;
        let cell = |x: i64, y: i64| -> Option<Cell> { self.line(y).map(|row| row[x as usize]) };
        let wraps = |y: i64| cell(cols - 1, y).is_some_and(|c| c.attr.contains(Attr::WRAP));
        match self.sel.snap {
            Snap::None => {}
            Snap::Word => {
                let Some(mut prev) = cell(p.x, p.y) else {
                    return;
                };
                let mut prev_delim = self.is_delim(prev.c);
                loop {
                    let mut new = Point {
                        x: p.x + dir,
                        y: p.y,
                    };
                    if !(0..cols).contains(&new.x) {
                        new.y += dir;
                        new.x = (new.x + cols) % cols;
                        // Across a line break only if the line wraps.
                        let wrapped = if dir > 0 { *p } else { new };
                        if !wraps(wrapped.y) {
                            break;
                        }
                    }
                    if new.x >= self.line_len_at(new.y) as i64 {
                        break;
                    }
                    let Some(c) = cell(new.x, new.y) else {
                        break;
                    };
                    let delim = self.is_delim(c.c);
                    if !c.attr.contains(Attr::WDUMMY)
                        && (delim != prev_delim || (delim && c.c != prev.c))
                    {
                        break;
                    }
                    *p = new;
                    prev = c;
                    prev_delim = delim;
                }
            }
            Snap::Line => {
                if dir < 0 {
                    p.x = 0;
                    while wraps(p.y - 1) {
                        p.y -= 1;
                    }
                } else {
                    p.x = cols - 1;
                    while wraps(p.y) && self.line(p.y + 1).is_some() {
                        p.y += 1;
                    }
                }
            }
        }
    }

    fn is_delim(&self, c: char) -> bool {
        c != '\0' && self.settings.word_delimiters.contains(&c)
    }
}
