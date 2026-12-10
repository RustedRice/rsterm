//! Sixel images on the back buffer. Each image the terminal holds becomes
//! an XRender picture the first time one of its tiles is drawn, kept until
//! the terminal frees the image. Tiles are composited over the cells' text
//! and background, so pixels a P2=1 image leaves unset show the cell's
//! background; the rest are opaque, whatever the window's alpha.
//!
//! An image is cut to the cell size of when it came in. Zoomed, its
//! picture is scaled to cover the same cells.

use std::collections::HashMap;
use std::ptr;

use x11::xft::XftDrawPicture;
use x11::xlib;
use x11::xrender::{
    CPRepeat, PictOpOver, PictStandardARGB32, Picture, RepeatPad, XRenderComposite,
    XRenderCreatePicture, XRenderFindStandardFormat, XRenderFreePicture, XRenderPictFormat,
    XRenderPictureAttributes, XRenderSetPictureFilter, XRenderSetPictureTransform, XTransform,
};

use crate::term::{Cell, Image, Term};

use super::window::X;

/// The pictures made of the terminal's images.
pub struct Pictures {
    dpy: *mut xlib::Display,
    /// Pixels as `Image` has them; null if the server can't, and images
    /// aren't drawn.
    format: *mut XRenderPictFormat,
    /// By image id.
    held: HashMap<u64, Held>,
}

struct Held {
    pic: Picture,
    /// The cell size its transform scales the image to.
    cell: (u32, u32),
}

impl Pictures {
    /// # Safety
    ///
    /// `dpy` is open, and stays open until this is dropped.
    pub unsafe fn new(dpy: *mut xlib::Display) -> Pictures {
        // SAFETY: per the contract.
        let format = unsafe { XRenderFindStandardFormat(dpy, PictStandardARGB32) };
        if format.is_null() {
            eprintln!("rsterm: warning: no ARGB32 picture format, images aren't drawn");
        }
        Pictures {
            dpy,
            format,
            held: HashMap::new(),
        }
    }

    /// Frees the pictures of images the terminal has freed.
    pub fn free(&mut self, ids: &[u64]) {
        for held in ids.iter().filter_map(|id| self.held.remove(id)) {
            // SAFETY: ours, and the display is open.
            unsafe { XRenderFreePicture(self.dpy, held.pic) };
        }
    }

    /// `img`'s picture, scaled for cells of `cell` pixels; made from it on
    /// `drawable`'s screen if there's none yet.
    fn get(&mut self, drawable: xlib::Drawable, img: &Image, cell: (u32, u32)) -> Option<Picture> {
        if self.format.is_null() {
            return None;
        }
        let dpy = self.dpy;
        let format = self.format;
        let held = (self.held.entry(img.id()))
            // SAFETY: the display is open; the format is ARGB32.
            .or_insert_with(|| unsafe { upload(dpy, drawable, format, img) });
        if held.cell != cell {
            held.cell = cell;
            // SAFETY: ours, and the display is open.
            unsafe { scale(dpy, held.pic, img, cell) };
        }
        Some(held.pic)
    }
}

impl Drop for Pictures {
    fn drop(&mut self) {
        for held in self.held.values() {
            // SAFETY: ours; `X` keeps the display open until after this.
            unsafe { XRenderFreePicture(self.dpy, held.pic) };
        }
    }
}

/// A picture of `img`, at its own size.
///
/// # Safety
///
/// `dpy` is open, and `format` is its ARGB32 format.
unsafe fn upload(
    dpy: *mut xlib::Display,
    drawable: xlib::Drawable,
    format: *mut XRenderPictFormat,
    img: &Image,
) -> Held {
    let (w, h) = (img.width as u32, img.height as u32);
    assert!(w > 0 && h > 0 && img.pixels.len() == img.width * img.height);
    // SAFETY: per the contract. `ximg` describes `img.pixels`, which
    // outlive the XPutImage reading them; Xlib copies them to the server,
    // in pieces if need be. The GC and pixmap are freed once used: the
    // picture keeps the pixmap.
    unsafe {
        let pixmap = xlib::XCreatePixmap(dpy, drawable, w, h, 32);
        let mut ximg: xlib::XImage = std::mem::zeroed();
        ximg.width = w as i32;
        ximg.height = h as i32;
        ximg.format = xlib::ZPixmap;
        ximg.data = img.pixels.as_ptr().cast_mut().cast();
        ximg.byte_order = if cfg!(target_endian = "little") {
            xlib::LSBFirst
        } else {
            xlib::MSBFirst
        };
        ximg.bitmap_unit = 32;
        ximg.bitmap_bit_order = ximg.byte_order;
        ximg.bitmap_pad = 32;
        ximg.depth = 32;
        ximg.bytes_per_line = (w * 4) as i32;
        ximg.bits_per_pixel = 32;
        assert!(xlib::XInitImage(&mut ximg) != 0, "a 32-bit XImage is valid");
        let gc = xlib::XCreateGC(dpy, pixmap, 0, ptr::null_mut());
        xlib::XPutImage(dpy, pixmap, gc, &mut ximg, 0, 0, 0, 0, w, h);
        xlib::XFreeGC(dpy, gc);

        // Padded, so a scaled image's edges blend only with themselves.
        let mut attrs: XRenderPictureAttributes = std::mem::zeroed();
        attrs.repeat = RepeatPad;
        let pic = XRenderCreatePicture(dpy, pixmap, format, CPRepeat as _, &attrs);
        xlib::XFreePixmap(dpy, pixmap);
        Held {
            pic,
            cell: (img.cell_width as u32, img.cell_height as u32),
        }
    }
}

/// Scales `pic`, of `img`, for cells of `cell` pixels.
///
/// # Safety
///
/// `dpy` is open and `pic` is a picture on it.
unsafe fn scale(dpy: *mut xlib::Display, pic: Picture, img: &Image, cell: (u32, u32)) {
    // The transform takes the screen's pixels to the image's.
    let fixed = |from: usize, to: u32| ((from << 16) as f64 / f64::from(to)).round() as i32;
    let mut t = XTransform {
        matrix: [
            [fixed(img.cell_width, cell.0), 0, 0],
            [0, fixed(img.cell_height, cell.1), 0],
            [0, 0, 1 << 16],
        ],
    };
    let unscaled = (img.cell_width, img.cell_height) == (cell.0 as usize, cell.1 as usize);
    let filter = if unscaled { c"nearest" } else { c"bilinear" };
    // SAFETY: per the contract.
    unsafe {
        XRenderSetPictureTransform(dpy, pic, &mut t);
        XRenderSetPictureFilter(dpy, pic, filter.as_ptr(), ptr::null_mut(), 0);
    }
}

impl X {
    /// Composites the image tiles of row `y`'s cells `xs` over what's drawn
    /// of them.
    pub fn draw_tiles(&mut self, term: &Term, y: usize, xs: std::ops::Range<usize>) {
        let cells = &term.row(y)[xs.clone()];
        let mut x = xs.start;
        let same =
            |a: &Cell, b: &Cell| a.img == b.img && (a.img == 0 || b.tile == a.tile.wrapping_add(1));
        for run in cells.chunk_by(same) {
            let (n, tile) = (run[0].img, run[0].tile);
            let start = x;
            x += run.len();
            let Some(img) = term.image(n) else {
                continue;
            };
            // A run may go on to the image's next row: break it there.
            let (mut col, mut row) = img.tile_cell(tile);
            let mut sx = start;
            while sx < x {
                let len = (img.cols - col).min(x - sx);
                self.draw_tile_run(img, (col, row), len, (sx, y));
                sx += len;
                (col, row) = (0, row + 1);
            }
        }
    }

    /// `len` of `img`'s tiles from its cell `(col, row)`, at cell `at`.
    fn draw_tile_run(
        &mut self,
        img: &Image,
        (col, row): (usize, usize),
        len: usize,
        at: (usize, usize),
    ) {
        let g = self.geom;
        let Some(pic) = self.pictures.get(self.win, img, (g.cw, g.ch)) else {
            return;
        };
        // In the screen's pixels, as scaled: no further than the image.
        let (sx, sy) = (col as u32 * g.cw, row as u32 * g.ch);
        let scaled = |px: usize, from: usize, to: u32| {
            (px as u64 * u64::from(to)).div_ceil(from as u64) as u32
        };
        let iw = scaled(img.width, img.cell_width, g.cw);
        let ih = scaled(img.height, img.cell_height, g.ch);
        let w = (len as u32 * g.cw).min(iw.saturating_sub(sx));
        let h = g.ch.min(ih.saturating_sub(sy));
        if w == 0 || h == 0 {
            return;
        }
        let (dx, dy) = g.origin(at.0, at.1);
        self.damage(dy, h);
        // SAFETY: compositing onto our own buffer's picture.
        unsafe {
            let dst = XftDrawPicture(self.draw);
            if dst == 0 {
                return;
            }
            XRenderComposite(
                self.dpy, PictOpOver, pic, 0, dst, sx as i32, sy as i32, 0, 0, dx, dy, w, h,
            );
        }
    }
}
