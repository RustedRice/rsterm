//! Images in cells. A sixel image is cut into cell-sized tiles, and each
//! cell it covers keeps the image's number and which tile it shows. So an
//! image scrolls into history with its rows, text written over it replaces
//! its tiles, and clearing the screen clears it, all as for characters.
//!
//! As with hyperlinks, cells don't let go of their numbers: when the
//! images held get too big, every cell is looked at and the images none of
//! them use are freed. If that's still too much, the oldest images go, from
//! their cells too.

use super::csi::strtol;
use super::sixel::{Decoded, Decoder};
use super::{Attr, Cell, Term, warn};

/// Bytes of pixels held, at most.
const MAX_BYTES: usize = 128 << 20;

/// Bytes of pixels held before freeing the unused ones. After that, twice
/// what's still in use.
const SWEEP_BYTES: usize = 16 << 20;

/// A cell's tile is a `u16`: taller images are cut short.
const MAX_TILES: usize = 1 << 16;

#[derive(Debug)]
pub struct Image {
    /// In pixels.
    pub width: usize,
    pub height: usize,
    /// The cells it covers. Its tiles are numbered along each row, then
    /// down.
    pub cols: usize,
    pub rows: usize,
    /// The cell size it was cut to. Zoomed, it's scaled to cover the same
    /// cells.
    pub cell_width: usize,
    pub cell_height: usize,
    /// 0xAARRGGBB, row by row. Alpha is 0 (the pixel is 0) or 255, so
    /// they're premultiplied as they are.
    pub pixels: Vec<u32>,
    /// Unique, and in the order images were added, which finds the
    /// oldest.
    id: u64,
}

impl Image {
    /// Never used again by another image, unlike its number: what a
    /// frontend keys what it made of the image on, until
    /// [`Term::take_freed_images`] says it's gone.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Which of the cells it covers tile `tile` is: `(column, row)`.
    pub fn tile_cell(&self, tile: u16) -> (usize, usize) {
        let t = usize::from(tile);
        (t % self.cols, t / self.cols)
    }

    fn bytes(&self) -> usize {
        self.pixels.len() * size_of::<u32>()
    }
}

#[derive(Debug, Default)]
pub(super) struct Images {
    /// Image `n` is at `n - 1`; `None` once freed.
    table: Vec<Option<Image>>,
    /// Freed numbers, to use again.
    free: Vec<u16>,
    /// The bytes of the pixels held.
    bytes: usize,
    /// Over this many bytes, the next new image first frees unused ones.
    sweep_at: usize,
    /// Images added so far.
    added: u64,
    /// The ids of the images freed since the frontend last asked.
    freed: Vec<u64>,
}

impl Images {
    pub(super) fn get(&self, n: u16) -> Option<&Image> {
        let i = usize::from(n).checked_sub(1)?;
        self.table.get(i)?.as_ref()
    }

    fn full(&self) -> bool {
        self.free.is_empty() && self.table.len() >= usize::from(u16::MAX)
    }

    /// It's time to free the images no cell uses, to add `bytes` more.
    fn should_sweep(&self, bytes: usize) -> bool {
        self.bytes + bytes >= self.sweep_at.max(SWEEP_BYTES) || self.full()
    }

    /// Frees every image `used` (by number) says isn't.
    fn sweep(&mut self, used: &[bool]) {
        for (n, _) in used.iter().enumerate().skip(1).filter(|(_, u)| !**u) {
            self.remove(n as u16);
        }
        self.sweep_at = 2 * self.bytes;
    }

    fn remove(&mut self, n: u16) {
        if let Some(img) = self.table[usize::from(n) - 1].take() {
            self.bytes -= img.bytes();
            self.free.push(n);
            self.freed.push(img.id);
        }
    }

    /// The image added first of those held.
    fn oldest(&self) -> Option<u16> {
        let (i, _) = (self.table.iter().enumerate())
            .filter_map(|(i, img)| Some((i, img.as_ref()?.id)))
            .min_by_key(|&(_, id)| id)?;
        Some(i as u16 + 1)
    }

    /// Adds `img`; there must be room.
    fn add(&mut self, mut img: Image) -> u16 {
        assert!(!self.full() && self.bytes + img.bytes() <= MAX_BYTES);
        self.added += 1;
        img.id = self.added;
        self.bytes += img.bytes();
        let n = match self.free.pop() {
            Some(n) => n,
            None => {
                self.table.push(None);
                self.table.len() as u16
            }
        };
        self.table[usize::from(n) - 1] = Some(img);
        n
    }
}

impl Term {
    /// The size of a cell in pixels, which sixel images are cut to. Until
    /// it's known, they're ignored.
    pub fn set_cell_size(&mut self, width: usize, height: usize) {
        self.cell_size = (width, height);
    }

    /// Image `n`, of a cell's `img`.
    pub fn image(&self, n: u16) -> Option<&Image> {
        self.images.get(n)
    }

    /// The ids of the images freed since the last call, for the frontend
    /// to free what it made of them.
    pub fn take_freed_images(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.images.freed)
    }

    /// A decoder for a sixel string with parameters `params`, or `None` to
    /// ignore it.
    pub(super) fn sixel_start(&self, params: &[u8]) -> Option<Box<Decoder>> {
        let (cw, ch) = self.cell_size;
        if cw == 0 || ch == 0 {
            return None;
        }
        let p2 = params
            .split(|&b| b == b';')
            .nth(1)
            .map_or(0, |p| strtol(p).0);
        // Past the screen's right edge it'd never be seen.
        let max_width = (self.cols - self.c.x) * cw;
        Some(Box::new(Decoder::new(max_width, p2.clamp(0, 2) as u32)))
    }

    /// Puts a finished sixel image on the screen, with its top left corner
    /// at the cursor. The screen scrolls as it goes down, and the cursor is
    /// left on its last row, in its first column, as xterm does.
    pub(super) fn sixel_finish(&mut self, decoder: Decoder) {
        let Some(Decoded {
            width,
            mut height,
            mut pixels,
        }) = decoder.finish()
        else {
            return;
        };
        let (cw, ch) = self.cell_size;
        // The window may have narrowed since it began.
        let cols = width.div_ceil(cw).min(self.cols - self.c.x);
        let mut rows = height.div_ceil(ch);
        if cols * rows > MAX_TILES {
            rows = MAX_TILES / cols;
            height = rows * ch;
            pixels.truncate(width * height);
            pixels.shrink_to_fit();
        }
        let img = Image {
            width,
            height,
            cols,
            rows,
            cell_width: cw,
            cell_height: ch,
            pixels,
            id: 0,
        };
        self.make_room(img.bytes());
        let n = self.images.add(img);
        self.place_image(n, cols, rows);
    }

    /// Frees images until `bytes` more fit.
    fn make_room(&mut self, bytes: usize) {
        if self.images.should_sweep(bytes) {
            let used = self.images_used();
            self.images.sweep(&used);
        }
        let mut evicted = vec![false; self.images.table.len() + 1];
        let mut any = false;
        while self.images.full() || self.images.bytes + bytes > MAX_BYTES {
            let n = self.images.oldest().expect("an image is held");
            self.images.remove(n);
            evicted[usize::from(n)] = true;
            any = true;
        }
        if any {
            warn(format_args!("too many images: the oldest are gone"));
            for cell in self.cells_mut().filter(|c| evicted[usize::from(c.img)]) {
                cell.img = 0;
                cell.tile = 0;
            }
            self.redraw();
        }
    }

    /// Which image numbers the screens and history use.
    fn images_used(&self) -> Vec<bool> {
        let mut used = vec![false; self.images.table.len() + 1];
        for cell in self.cells() {
            used[usize::from(cell.img)] = true;
        }
        used
    }

    /// Writes image `n`'s tiles from the cursor, `cols` × `rows`, moving
    /// down a row (as IND) between rows.
    fn place_image(&mut self, n: u16, cols: usize, rows: usize) {
        let x0 = self.c.x;
        let blank = Cell {
            c: ' ',
            attr: Attr::empty(),
            link: 0,
            img: n,
            tile: 0,
            ..self.c.pen
        };
        for row in 0..rows {
            if row > 0 {
                if self.c.y == self.bot {
                    self.scroll_up(self.top, 1, true);
                } else {
                    self.move_to(x0 as i64, self.c.y as i64 + 1);
                }
            }
            let y = self.c.y;
            for col in 0..cols {
                let x = x0 + col;
                if self.selected_on_screen(x, y) {
                    self.selection_clear();
                }
                let tile = (row * cols + col) as u16;
                self.set_char(' ', Cell { tile, ..blank }, x, y);
            }
        }
        self.move_to(x0 as i64, self.c.y as i64);
    }
}
