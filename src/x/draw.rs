//! Drawing the terminal on the back buffer: st's `xdrawline`,
//! `xmakeglyphfontspecs`, `xdrawglyphfontspecs` and `xdrawcursor`.

use x11::xft::{XftDrawGlyphFontSpec, XftDrawSetClip, XftDrawSetClipRectangles, XftGlyphFontSpec};
use x11::xlib::XRectangle;

use crate::config::CursorShape;
use crate::term::{Attr, CURSOR_COLOR, Cell, Color, DEFAULT_FG, REVERSE_CURSOR_COLOR, Term};

use super::color::{Look, cell_colors};
use super::font::Style;
use super::window::X;

/// What a run of cells drawn together must share.
const RUN_ATTRS: Attr = Attr::WRAP.complement();

/// How the frontend's state changes what's drawn.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub reverse: bool,
    pub blink_hidden: bool,
    pub focused: bool,
    pub cursor_hidden: bool,
    pub cursor_shape: CursorShape,
    pub cursor_thickness: u32,
    pub default_attr: u16,
}

impl X {
    fn look(&self, frame: &Frame) -> Look {
        Look {
            reverse_screen: frame.reverse,
            blink_hidden: frame.blink_hidden,
            bad_fonts: self.fonts.bad(),
            default_attr: frame.default_attr,
        }
    }

    /// Row `y` of `term`, in runs of cells that look the same: every run's
    /// background first, then every run's glyphs, clipped only to the row,
    /// so a glyph wider than its cells (a Nerd Font icon, say) isn't cut
    /// off by the next run's background.
    pub fn draw_row(&mut self, term: &Term, y: usize, frame: &Frame) {
        let look = self.look(frame);
        // Each run's first cell, its look, and where its chars start.
        let mut runs: Vec<(usize, Cell, usize)> = Vec::new();
        let mut chars = Vec::with_capacity(term.cols());
        for (x, &cell) in term.row(y).iter().enumerate() {
            if cell.attr.contains(Attr::WDUMMY) {
                continue;
            }
            let cell = shown(term, cell, x, y);
            if !runs
                .last()
                .is_some_and(|(_, base, _)| same_look(base, &cell))
            {
                runs.push((x, cell, chars.len()));
            }
            chars.push(cell.c);
        }
        let ends = runs.iter().skip(1).map(|r| r.2).chain([chars.len()]);
        for (&(x, base, from), to) in runs.iter().zip(ends.clone()) {
            self.draw_bg(base, to - from, x, y, term, &look);
        }
        let g = self.geom;
        let (gx, winy) = g.origin(0, y);
        self.set_clip(gx, winy, term.cols() as u32 * g.cw);
        for (&(x, base, from), to) in runs.iter().zip(ends) {
            self.draw_fg(base, &chars[from..to], x, y, &look);
        }
        self.unset_clip();
        self.draw_tiles(term, y, 0..term.cols());
    }

    /// The cursor at `(cx, cy)`, over the row drawn there. Where it was
    /// is up to the caller to draw over, by redrawing that row: its
    /// neighbours' glyphs may reach into the cell.
    pub fn draw_cursor(&mut self, term: &Term, (cx, cy): (usize, usize), frame: &Frame) {
        let look = self.look(frame);
        if frame.cursor_hidden {
            return;
        }

        let (mut g, outline) = cursor_cell(term.row(cy)[cx], term.selected(cx, cy), frame.reverse);
        let outline = match outline {
            Some(i) => self.palette.current[usize::from(i)],
            None => cell_colors(g.attr, g.fg, g.bg, &self.palette.current, &look).1,
        };
        let outline = self.color(outline);

        let (x, y) = self.geom.origin(cx, cy);
        let (cw, ch) = (self.geom.cw, self.geom.ch);
        let thick = frame.cursor_thickness;
        if !frame.focused {
            // Hollow.
            self.rect(&outline, x, y, cw - 1, 1);
            self.rect(&outline, x, y, 1, ch - 1);
            self.rect(&outline, x + cw as i32 - 1, y, 1, ch - 1);
            self.rect(&outline, x, y + ch as i32 - 1, cw, 1);
            return;
        }
        match frame.cursor_shape {
            CursorShape::Block => self.draw_cell(g, cx, cy, term, &look),
            CursorShape::Snowman => {
                g.c = '☃';
                self.draw_cell(g, cx, cy, term, &look);
            }
            CursorShape::Underline => {
                self.rect(&outline, x, y + (ch - thick.min(ch)) as i32, cw, thick)
            }
            CursorShape::Bar => self.rect(&outline, x, y, thick, ch),
        }
    }

    /// `cell` alone, its glyph clipped to it.
    fn draw_cell(&mut self, cell: Cell, x: usize, y: usize, term: &Term, look: &Look) {
        let chars: &[char] = if cell.attr.contains(Attr::WDUMMY) {
            &[]
        } else {
            &[cell.c]
        };
        let n = chars.len();
        self.draw_bg(cell, n, x, y, term, look);
        let (winx, winy) = self.geom.origin(x, y);
        self.set_clip(winx, winy, self.run_width(cell, n));
        self.draw_fg(cell, chars, x, y, look);
        self.unset_clip();
    }

    /// How wide `n` cells' worth of characters in `base`'s style are: wide
    /// characters take two cells each.
    fn run_width(&self, base: Cell, n: usize) -> u32 {
        let cells = if base.attr.contains(Attr::WIDE) { 2 } else { 1 };
        n as u32 * cells * self.geom.cw
    }

    /// The background of `n` characters in `base`'s colors from cell
    /// `(x, y)` on, and the border next to them if they're at the edge.
    fn draw_bg(&mut self, base: Cell, n: usize, x: usize, y: usize, term: &Term, look: &Look) {
        let g = self.geom;
        let (winx, winy) = g.origin(x, y);
        let width = self.run_width(base, n);
        let (tw, th) = (term.cols() as u32 * g.cw, term.rows() as u32 * g.ch);
        let (w, h) = (g.w as i32, g.h as i32);
        let (gx, gy) = g.grid_origin();
        let right = winx + width as i32;
        let bottom = winy + g.ch as i32;
        let last_row = bottom >= gy + th as i32;

        // The border next to the edge cells is cleared with them.
        let reverse = look.reverse_screen;
        let top = if y == 0 { 0 } else { winy };
        if x == 0 {
            self.clear(0, top, gx, if last_row { h } else { bottom }, reverse);
        }
        if right >= gx + tw as i32 {
            self.clear(right, top, w, if last_row { h } else { bottom }, reverse);
        }
        if y == 0 {
            self.clear(winx, 0, right, gy, reverse);
        }
        if last_row {
            self.clear(winx, bottom, right, h, reverse);
        }

        let (_, bg) = cell_colors(base.attr, base.fg, base.bg, &self.palette.current, look);
        let bg = self.color(bg);
        self.rect(&bg, winx, winy, width, g.ch);
    }

    /// `chars` in `base`'s style and colors, from cell `(x, y)` on, over
    /// their background, within whatever clip is set.
    fn draw_fg(&mut self, base: Cell, chars: &[char], x: usize, y: usize, look: &Look) {
        let (winx, winy) = self.geom.origin(x, y);
        let width = self.run_width(base, chars.len());
        let advance = self.run_width(base, 1);
        let style = Style::of(base.attr);
        let baseline = winy + self.fonts.ascent(style);
        let specs: Vec<XftGlyphFontSpec> = chars
            .iter()
            .enumerate()
            .map(|(i, &c)| {
                let (font, glyph) = self.fonts.glyph(style, c);
                XftGlyphFontSpec {
                    font,
                    glyph,
                    x: (winx + (i as u32 * advance) as i32) as i16,
                    y: baseline as i16,
                }
            })
            .collect();

        let (fg, _) = cell_colors(base.attr, base.fg, base.bg, &self.palette.current, look);
        let fg = self.color(fg);
        // SAFETY: drawing on our own buffer; the specs' fonts are open.
        unsafe { XftDrawGlyphFontSpec(self.draw, &fg, specs.as_ptr(), specs.len() as i32) };
        let ascent = self.fonts.ascent(Style::Regular) as f32 * self.scale.1;
        if base.attr.contains(Attr::UNDERLINE) {
            self.rect(&fg, winx, winy + ascent as i32 + 1, width, 1);
        }
        if base.attr.contains(Attr::STRUCK) {
            self.rect(&fg, winx, winy + (2.0 * ascent / 3.0) as i32, width, 1);
        }
    }

    /// Clips glyphs to `width` pixels from `(x, y)`, one row high: Xft
    /// draws outside the glyphs' cells. Undone by `unset_clip`.
    fn set_clip(&mut self, x: i32, y: i32, width: u32) {
        let r = XRectangle {
            x: 0,
            y: 0,
            width: width as u16,
            height: self.geom.ch as u16,
        };
        // SAFETY: our own draw; the rectangle is copied.
        unsafe { XftDrawSetClipRectangles(self.draw, x, y, &r, 1) };
    }

    fn unset_clip(&mut self) {
        // SAFETY: our own draw.
        unsafe { XftDrawSetClip(self.draw, std::ptr::null_mut()) };
    }
}

/// `cell`, at `(x, y)` of the view, as drawn: reversed if selected,
/// underlined under the pointer if part of a URL.
fn shown(term: &Term, mut cell: Cell, x: usize, y: usize) -> Cell {
    if term.selected(x, y) {
        cell.attr.toggle(Attr::REVERSE);
    }
    if term.url_hovered(x, y) {
        cell.attr.insert(Attr::UNDERLINE);
    }
    cell
}

/// How the block cursor draws `cell`, and the palette entry the hollow,
/// underline and bar cursors are drawn in; `None` for the block's
/// background.
///
/// Over plain text it's the dynamic-cursor-color patch: the cell with its
/// colors swapped, so the cursor shows up on any background. Over selected
/// text or a reversed screen it's st's fixed cursor colors.
fn cursor_cell(cell: Cell, selected: bool, reverse_screen: bool) -> (Cell, Option<u16>) {
    let mut g = cell;
    g.attr &= Attr::BOLD | Attr::ITALIC | Attr::UNDERLINE | Attr::STRUCK | Attr::WIDE;
    if !selected && !reverse_screen {
        // Keep what decides the cell's colors (but not blinking, so the
        // cursor doesn't blink with it), then swap them.
        g.attr |= cell.attr & (Attr::FAINT | Attr::REVERSE | Attr::INVISIBLE);
        g.attr.toggle(Attr::REVERSE);
        return (g, None);
    }
    let (fg, bg, outline) = match (reverse_screen, selected) {
        (true, true) => (REVERSE_CURSOR_COLOR, DEFAULT_FG, CURSOR_COLOR),
        (true, false) => (CURSOR_COLOR, DEFAULT_FG, REVERSE_CURSOR_COLOR),
        (false, _) => (DEFAULT_FG, REVERSE_CURSOR_COLOR, REVERSE_CURSOR_COLOR),
    };
    if reverse_screen {
        g.attr.insert(Attr::REVERSE);
    }
    (g.fg, g.bg) = (Color::Index(fg), Color::Index(bg));
    (g, Some(outline))
}

fn same_look(a: &Cell, b: &Cell) -> bool {
    (a.attr & RUN_ATTRS) == (b.attr & RUN_ATTRS) && a.fg == b.fg && a.bg == b.bg
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::{DEFAULT_BG, PALETTE_LEN};
    use crate::x::color::Rgba;

    fn colors(cell: Cell) -> (Rgba, Rgba) {
        let palette: Vec<Rgba> = (0..PALETTE_LEN)
            .map(|i| Rgba::opaque(i as u16, 0, 0))
            .collect();
        cell_colors(cell.attr, cell.fg, cell.bg, &palette, &Look::default())
    }

    fn cell(attr: Attr, fg: u16, bg: u16) -> Cell {
        Cell {
            c: 'x',
            attr,
            fg: Color::Index(fg),
            bg: Color::Index(bg),
            ..Cell::default()
        }
    }

    #[test]
    fn cursor_swaps_the_cells_colors() {
        for c in [
            cell(Attr::empty(), DEFAULT_FG, DEFAULT_BG),
            cell(Attr::empty(), 2, 4),
            cell(Attr::REVERSE, 2, 4),
            cell(Attr::BOLD, 1, 4),
            cell(Attr::FAINT | Attr::BLINK, 100, 4),
        ] {
            let (g, outline) = cursor_cell(c, false, false);
            let (f, b) = colors(c);
            assert_eq!(colors(g), (b, f), "{c:?}");
            assert_eq!(outline, None);
            assert!(!g.attr.contains(Attr::BLINK));
        }
    }

    #[test]
    fn cursor_keeps_hidden_text_hidden() {
        let (g, _) = cursor_cell(cell(Attr::INVISIBLE, 2, 4), false, false);
        let (f, b) = colors(g);
        assert_eq!(f, b);
        assert_eq!(b, Rgba::opaque(2, 0, 0));
    }

    #[test]
    fn cursor_over_selection_or_reverse_screen_is_fixed() {
        let c = cell(Attr::empty(), 2, 4);
        let (g, outline) = cursor_cell(c, true, false);
        assert_eq!(
            (g.fg, g.bg),
            (Color::Index(DEFAULT_FG), Color::Index(REVERSE_CURSOR_COLOR))
        );
        assert_eq!(outline, Some(REVERSE_CURSOR_COLOR));
        let (g, outline) = cursor_cell(c, false, true);
        assert!(g.attr.contains(Attr::REVERSE));
        assert_eq!(g.fg, Color::Index(CURSOR_COLOR));
        assert_eq!(outline, Some(REVERSE_CURSOR_COLOR));
    }
}
