//! The X connection and the terminal's window: st's `xinit`, `xhints`,
//! `xloadcols`, titles, urgency, the bell and the input method. Together
//! with `font`, `draw` and `selection` this holds the frontend's `unsafe`.

use std::ffi::{CString, c_int, c_long, c_uint, c_ulong, c_void};
use std::ptr;

use x11::xft::{
    XftColor, XftColorAllocValue, XftDraw, XftDrawChange, XftDrawCreate, XftDrawDestroy,
};
use x11::xlib::{self, Atom, Window, XEvent};
use x11::xrender::{XRenderColor, XRenderFindVisualFormat};

use crate::args::Args;
use crate::config::{Colors, Config};
use crate::term::{DEFAULT_BG, DEFAULT_FG, PALETTE_LEN, Scroll};

use super::KeySym;
use super::color::{Rgba, fixed};
use super::font::Fonts;
use super::image::Pictures;
use super::selection::Selections;

/// The window's size and the cell grid in it, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geom {
    pub w: u32,
    pub h: u32,
    pub cw: u32,
    pub ch: u32,
    pub border: u32,
}

impl Geom {
    /// How many cells fit, at least 1×1: st's `cresize`.
    pub fn cells(&self) -> (usize, usize) {
        let fit = |px: u32, cell: u32| (px.saturating_sub(2 * self.border) / cell).max(1);
        (fit(self.w, self.cw) as usize, fit(self.h, self.ch) as usize)
    }

    /// The window size that holds `cols` × `rows` cells.
    pub fn for_cells(&self, cols: usize, rows: usize) -> (u32, u32) {
        (
            2 * self.border + cols as u32 * self.cw,
            2 * self.border + rows as u32 * self.ch,
        )
    }

    /// Top left of the grid: anchored `border` in from the window's top
    /// left, with the pixels the cells don't fill left over on the right
    /// and bottom (st's anysize "expected" variant).
    pub fn grid_origin(&self) -> (i32, i32) {
        (self.border as i32, self.border as i32)
    }

    /// The cell under window point `(x, y)`, held inside the `cols` ×
    /// `rows` grid: st's `evcol` and `evrow`.
    pub fn cell_at(&self, x: i32, y: i32, cols: usize, rows: usize) -> (usize, usize) {
        let (gx, gy) = self.grid_origin();
        let at = |p: i32, cell: u32, n: usize| {
            let p = p.clamp(0, (n as u32 * cell) as i32 - 1);
            p as usize / cell as usize
        };
        (at(x - gx, self.cw, cols), at(y - gy, self.ch, rows))
    }

    /// Top left of cell `(x, y)`.
    pub fn origin(&self, x: usize, y: usize) -> (i32, i32) {
        let (gx, gy) = self.grid_origin();
        (
            gx + (x as u32 * self.cw) as i32,
            gy + (y as u32 * self.ch) as i32,
        )
    }
}

pub struct Atoms {
    pub xembed: Atom,
    pub wm_delete: Atom,
    net_wm_name: Atom,
    net_wm_icon_name: Atom,
    pub clipboard: Atom,
    pub targets: Atom,
    pub incr: Atom,
    /// What selections are asked for and offered as.
    pub utf8: Atom,
}

/// The palette as configured, and as it is now after OSC 4 and friends.
pub struct Palette {
    pub configured: Vec<Rgba>,
    pub current: Vec<Rgba>,
}

/// The input method and its context. Xlib's callbacks reach this through
/// a raw pointer when the IM server goes away and comes back, so it lives
/// on the heap and is only touched through that pointer.
struct Ime {
    dpy: *mut xlib::Display,
    win: Window,
    xim: xlib::XIM,
    xic: xlib::XIC,
    spot: xlib::XPoint,
    /// `XNSpotLocation` pointing at `spot`.
    spotlist: *mut c_void,
}

/// Closes the display when dropped. `X` keeps it as its last field so
/// everything else is freed while the display is still open.
struct Conn(*mut xlib::Display);

impl Drop for Conn {
    fn drop(&mut self) {
        // SAFETY: opened in `X::open` and not used after this.
        unsafe { xlib::XCloseDisplay(self.0) };
    }
}

pub struct X {
    pub dpy: *mut xlib::Display,
    screen: c_int,
    visual: *mut xlib::Visual,
    cmap: xlib::Colormap,
    depth: c_int,
    alpha_bits: AlphaBits,
    pub win: Window,
    /// The back buffer everything is drawn on, then copied to `win`.
    buf: xlib::Pixmap,
    /// The rows of pixels drawn on `buf` since it was last copied, from
    /// and to.
    damage: Option<(i32, i32)>,
    gc: xlib::GC,
    pub draw: *mut XftDraw,
    pub atoms: Atoms,
    event_mask: c_long,
    ime: *mut Ime,
    pub fonts: Fonts,
    pub palette: Palette,
    pub geom: Geom,
    /// `cw_scale` and `ch_scale`.
    pub scale: (f32, f32),
    /// `-i`: the window keeps the size it starts with.
    fixed: bool,
    /// Where `-g` put the window, if it did, and from which corner.
    position: Option<(i32, i32, c_int)>,
    class: CString,
    name: CString,
    /// `-t`, else the command, else `rsterm`: the title when the program
    /// sets none.
    default_title: String,
    pub sel: Selections,
    /// The pointer's shapes, indexed by [`Pointer`].
    pointers: [xlib::Cursor; 3],
    pointer: Pointer,
    pub pictures: Pictures,
    _conn: Conn,
}

/// Which configured shape the pointer shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointer {
    /// `mouse_shape`: selecting text.
    Text,
    /// `url_mouse_shape`: over a URL a click would open.
    Url,
    /// `app_mouse_shape`: the application has the mouse.
    App,
}

/// Sets the locale from the environment, which the input method needs.
/// Once, before [`X::open`].
pub fn init_locale() {
    // SAFETY: called before any other thread exists; the strings are static.
    unsafe {
        if libc::setlocale(libc::LC_CTYPE, c"".as_ptr()).is_null() || xlib::XSupportsLocale() == 0 {
            eprintln!("rsterm: warning: no locale support");
        }
        xlib::XSetLocaleModifiers(c"".as_ptr());
    }
}

fn cstring(s: &str) -> CString {
    // A title from a program can hold a NUL; X can't, so it ends there.
    let s = s.split('\0').next().unwrap_or_default();
    CString::new(s).expect("NULs are cut off")
}

impl X {
    /// st's `xinit`: connects, loads fonts and colors, and creates and maps
    /// a window for `cols` × `rows` cells.
    pub fn open(config: &Config, args: &Args, cols: usize, rows: usize) -> Result<X, String> {
        // SAFETY: every pointer comes from Xlib and is checked before use;
        // what's created is owned by the `X` returned.
        unsafe {
            let dpy = xlib::XOpenDisplay(ptr::null());
            if dpy.is_null() {
                return Err("can't open display".into());
            }
            let conn = Conn(dpy);
            let screen = xlib::XDefaultScreen(dpy);
            let root = xlib::XRootWindow(dpy, screen);
            // A see-through background needs a visual with an alpha channel
            // (st's alpha patch); otherwise the default one does.
            let argb = if config.alpha < 1.0 {
                let argb = argb_visual(dpy, screen);
                if argb.is_none() {
                    eprintln!("rsterm: warning: no 32-bit visual, alpha is ignored");
                }
                argb
            } else {
                None
            };
            let (visual, depth, cmap, alpha_bits) = match argb {
                Some((visual, bits)) => (
                    visual,
                    32,
                    xlib::XCreateColormap(dpy, root, visual, xlib::AllocNone),
                    bits,
                ),
                None => (
                    xlib::XDefaultVisual(dpy, screen),
                    xlib::XDefaultDepth(dpy, screen),
                    xlib::XDefaultColormap(dpy, screen),
                    AlphaBits::NONE,
                ),
            };
            // Colors are worked out client-side, which needs TrueColor. Any
            // server from this century has it.
            if (*visual).class != xlib::TrueColor {
                return Err("the default visual isn't TrueColor".into());
            }

            super::font::init()?;
            let fonts = Fonts::load(
                dpy,
                screen,
                &config.font,
                None,
                (config.cw_scale, config.ch_scale),
            )?;
            let bg_alpha = if argb.is_some() {
                (config.alpha * f32::from(u16::MAX)).round() as u16
            } else {
                u16::MAX
            };
            let mut colors = config.colors.clone();
            super::resources::load_colors(
                dpy,
                args.name.as_deref().unwrap_or(super::resources::NAME),
                args.class.as_deref().unwrap_or(super::resources::CLASS),
                &mut colors,
            );
            let palette = load_palette(dpy, cmap, &colors, bg_alpha)?;

            let mut geom = Geom {
                w: 0,
                h: 0,
                cw: fonts.cw,
                ch: fonts.ch,
                border: config.border_px,
            };
            (geom.w, geom.h) = geom.for_cells(cols, rows);
            let position = args.geometry.and_then(|g| {
                let (mut x, mut y) = (g.x?, g.y.unwrap_or(0));
                if g.x_negative {
                    x += xlib::XDisplayWidth(dpy, screen) - geom.w as i32 - 2;
                }
                if g.y_negative {
                    y += xlib::XDisplayHeight(dpy, screen) - geom.h as i32 - 2;
                }
                let gravity = match (g.x_negative, g.y_negative) {
                    (false, false) => xlib::NorthWestGravity,
                    (true, false) => xlib::NorthEastGravity,
                    (false, true) => xlib::SouthWestGravity,
                    (true, true) => xlib::SouthEastGravity,
                };
                Some((x, y, gravity))
            });
            let (x, y) = position.map_or((0, 0), |(x, y, _)| (x, y));

            let event_mask = xlib::FocusChangeMask
                | xlib::KeyPressMask
                | xlib::KeyReleaseMask
                | xlib::ExposureMask
                | xlib::VisibilityChangeMask
                | xlib::StructureNotifyMask
                // Always, for the URL under the pointer; reports filter
                // motion by mouse mode.
                | xlib::PointerMotionMask
                | xlib::LeaveWindowMask
                | xlib::ButtonPressMask
                | xlib::ButtonReleaseMask;
            let bg = xft_color(
                dpy,
                visual,
                cmap,
                alpha_bits,
                palette.current[usize::from(DEFAULT_BG)],
            );
            let mut attrs: xlib::XSetWindowAttributes = std::mem::zeroed();
            attrs.background_pixel = bg.pixel;
            attrs.border_pixel = bg.pixel;
            attrs.bit_gravity = xlib::NorthWestGravity;
            attrs.event_mask = event_mask;
            attrs.colormap = cmap;
            let win = xlib::XCreateWindow(
                dpy,
                root,
                x,
                y,
                geom.w,
                geom.h,
                0,
                depth,
                xlib::InputOutput as c_uint,
                visual,
                xlib::CWBackPixel
                    | xlib::CWBorderPixel
                    | xlib::CWBitGravity
                    | xlib::CWEventMask
                    | xlib::CWColormap,
                &mut attrs,
            );
            if let Some(parent) = args.embed.filter(|&p| p != 0) {
                xlib::XReparentWindow(dpy, win, parent, x, y);
            }

            let mut gcvalues: xlib::XGCValues = std::mem::zeroed();
            gcvalues.graphics_exposures = xlib::False;
            let gc = xlib::XCreateGC(
                dpy,
                win,
                xlib::GCGraphicsExposures as c_ulong,
                &mut gcvalues,
            );
            let buf = xlib::XCreatePixmap(dpy, win, geom.w, geom.h, depth as c_uint);
            xlib::XSetForeground(dpy, gc, bg.pixel);
            xlib::XFillRectangle(dpy, buf, gc, 0, 0, geom.w, geom.h);
            let draw = XftDrawCreate(dpy, buf, visual, cmap);
            if draw.is_null() {
                return Err("can't create an Xft drawable".into());
            }

            let ime = Box::into_raw(Box::new(Ime {
                dpy,
                win,
                xim: ptr::null_mut(),
                xic: ptr::null_mut(),
                spot: xlib::XPoint { x: 0, y: 0 },
                spotlist: ptr::null_mut(),
            }));
            if !ime_open(ime) {
                xlib::XRegisterIMInstantiateCallback(
                    dpy,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    Some(ime_instantiate),
                    ime.cast(),
                );
            }

            let xcolor = |i: u8| {
                let c = palette.current[usize::from(i)];
                xlib::XColor {
                    pixel: 0,
                    red: c.r,
                    green: c.g,
                    blue: c.b,
                    flags: 0,
                    pad: 0,
                }
            };
            let (mut fg, mut bg) = (xcolor(config.mouse_fg), xcolor(config.mouse_bg));
            let pointers = [
                &config.mouse_shape,
                &config.url_mouse_shape,
                &config.app_mouse_shape,
            ]
            .map(|name| {
                let shape = super::cursor_shape(name).expect("mouse shapes are validated");
                let cursor = xlib::XCreateFontCursor(dpy, shape);
                xlib::XRecolorCursor(dpy, cursor, &mut fg, &mut bg);
                cursor
            });
            xlib::XDefineCursor(dpy, win, pointers[Pointer::Text as usize]);

            let atom = |name: &std::ffi::CStr| xlib::XInternAtom(dpy, name.as_ptr(), xlib::False);
            let atoms = Atoms {
                xembed: atom(c"_XEMBED"),
                wm_delete: atom(c"WM_DELETE_WINDOW"),
                net_wm_name: atom(c"_NET_WM_NAME"),
                net_wm_icon_name: atom(c"_NET_WM_ICON_NAME"),
                clipboard: atom(c"CLIPBOARD"),
                targets: atom(c"TARGETS"),
                incr: atom(c"INCR"),
                utf8: atom(c"UTF8_STRING"),
            };
            let mut protocols = [atoms.wm_delete];
            xlib::XSetWMProtocols(dpy, win, protocols.as_mut_ptr(), 1);
            let pid = c_long::from(libc::getpid());
            xlib::XChangeProperty(
                dpy,
                win,
                atom(c"_NET_WM_PID"),
                xlib::XA_CARDINAL,
                32,
                xlib::PropModeReplace,
                (&raw const pid).cast(),
                1,
            );

            let x = X {
                dpy,
                screen,
                visual,
                cmap,
                depth,
                alpha_bits,
                win,
                buf,
                damage: None,
                gc,
                draw,
                event_mask,
                ime,
                fonts,
                palette,
                geom,
                scale: (config.cw_scale, config.ch_scale),
                fixed: args.fixed,
                position,
                class: cstring(args.class.as_deref().unwrap_or(&config.term_name)),
                name: cstring(args.name.as_deref().unwrap_or(&config.term_name)),
                default_title: args.title(),
                sel: Selections::new(atoms.utf8),
                atoms,
                pointers,
                pointer: Pointer::Text,
                pictures: Pictures::new(dpy),
                _conn: conn,
            };
            x.set_title(None);
            x.set_hints();
            xlib::XMapWindow(dpy, win);
            xlib::XSync(dpy, xlib::False);
            Ok(x)
        }
    }

    pub fn fd(&self) -> c_int {
        // SAFETY: the display is open.
        unsafe { xlib::XConnectionNumber(self.dpy) }
    }

    /// The next queued event, without blocking. Events the input method
    /// takes are dropped.
    pub fn next_event(&mut self) -> Option<XEvent> {
        // SAFETY: the display is open; XNextEvent fills `ev` in.
        unsafe {
            while xlib::XPending(self.dpy) > 0 {
                let mut ev: XEvent = std::mem::zeroed();
                xlib::XNextEvent(self.dpy, &mut ev);
                if xlib::XFilterEvent(&mut ev, 0) == 0 {
                    return Some(ev);
                }
            }
        }
        None
    }

    /// Blocks for the next event, past those the input method takes.
    pub fn wait_event(&mut self) -> XEvent {
        // SAFETY: the display is open; XNextEvent fills `ev` in.
        unsafe {
            loop {
                let mut ev: XEvent = std::mem::zeroed();
                xlib::XNextEvent(self.dpy, &mut ev);
                if xlib::XFilterEvent(&mut ev, 0) == 0 {
                    return ev;
                }
            }
        }
    }

    /// Events are queued already, so polling the connection won't see them.
    pub fn pending(&self) -> bool {
        // SAFETY: the display is open.
        unsafe { xlib::XPending(self.dpy) > 0 }
    }

    pub fn flush(&self) {
        // SAFETY: the display is open.
        unsafe { xlib::XFlush(self.dpy) };
    }

    /// Makes the back buffer `geom`'s new size, cleared. st's `xresize`.
    pub fn resize(&mut self, w: u32, h: u32, reverse: bool) {
        self.geom.w = w;
        self.geom.h = h;
        // SAFETY: the old pixmap is ours and is replaced before any use.
        unsafe {
            xlib::XFreePixmap(self.dpy, self.buf);
            self.buf = xlib::XCreatePixmap(self.dpy, self.win, w, h, self.depth as c_uint);
            XftDrawChange(self.draw, self.buf);
        }
        self.clear(0, 0, w as i32, h as i32, reverse);
    }

    /// An `XftColor` for `c`. Worked out client-side on a TrueColor
    /// visual, so nothing needs freeing.
    pub fn color(&self, c: Rgba) -> XftColor {
        // SAFETY: the display is open.
        unsafe { xft_color(self.dpy, self.visual, self.cmap, self.alpha_bits, c) }
    }

    /// Fills the rectangle from `(x1, y1)` to `(x2, y2)` with the default
    /// background. st's `xclear`.
    pub fn clear(&mut self, x1: i32, y1: i32, x2: i32, y2: i32, reverse: bool) {
        let index = if reverse { DEFAULT_FG } else { DEFAULT_BG };
        let c = self.color(self.palette.current[usize::from(index)]);
        self.rect(&c, x1, y1, (x2 - x1).max(0) as u32, (y2 - y1).max(0) as u32);
    }

    pub fn rect(&mut self, c: &XftColor, x: i32, y: i32, w: u32, h: u32) {
        self.damage(y, h);
        // SAFETY: drawing on our own buffer.
        unsafe { x11::xft::XftDrawRect(self.draw, c, x, y, w, h) };
    }

    /// Pixel rows `y..y + h` of the back buffer were drawn on.
    pub fn damage(&mut self, y: i32, h: u32) {
        if h == 0 {
            return;
        }
        let (y1, y2) = (y, y + h as i32);
        let (y1, y2) = self
            .damage
            .map_or((y1, y2), |(a, b)| (a.min(y1), b.max(y2)));
        self.damage = Some((y1, y2));
    }

    /// Moves what's drawn of the grid's rows as `s` says they moved.
    pub fn scroll(&mut self, s: Scroll, cols: usize) {
        let shift = s.n.unsigned_abs();
        let (from, to) = if s.n > 0 {
            (s.top + shift, s.top)
        } else {
            (s.top, s.top + shift)
        };
        let g = self.geom;
        let (x, sy) = g.origin(0, from);
        let (_, dy) = g.origin(0, to);
        let (w, h) = (
            cols as u32 * g.cw,
            (s.bot + 1 - s.top - shift) as u32 * g.ch,
        );
        self.damage(dy, h);
        // SAFETY: copying within our own buffer; the server sorts out the
        // overlap.
        unsafe { xlib::XCopyArea(self.dpy, self.buf, self.buf, self.gc, x, sy, w, h, x, dy) };
    }

    /// Shows what changed on the back buffer.
    pub fn present(&mut self) {
        let Some((y1, y2)) = self.damage.take() else {
            return;
        };
        let (y1, y2) = (y1.max(0), y2.min(self.geom.h as i32));
        if y1 >= y2 {
            return;
        }
        // SAFETY: copying between our own drawables.
        unsafe {
            xlib::XCopyArea(
                self.dpy,
                self.buf,
                self.win,
                self.gc,
                0,
                y1,
                self.geom.w,
                (y2 - y1) as u32,
                0,
                y1,
            );
        }
    }

    /// Loads the font again at pixel size `size`, or at the size its name
    /// says for `None`. The cell size changes with it.
    pub fn reload_fonts(&mut self, name: &str, size: Option<f64>) -> Result<(), String> {
        self.fonts = Fonts::load(self.dpy, self.screen, name, size, self.scale)?;
        self.geom.cw = self.fonts.cw;
        self.geom.ch = self.fonts.ch;
        Ok(())
    }

    /// Size hints, class and input hint for the window manager. st's
    /// `xhints`, less the resize increments.
    pub fn set_hints(&self) {
        let g = &self.geom;
        // SAFETY: the hints are allocated by Xlib, filled in and freed; the
        // class strings outlive the call.
        unsafe {
            let size = xlib::XAllocSizeHints();
            if size.is_null() {
                return;
            }
            let s = &mut *size;
            // No resize increments (st's anysize patch): the window takes
            // whatever size the window manager gives it, and the grid stays
            // at its top left.
            s.flags = xlib::PSize | xlib::PMinSize;
            s.width = g.w as c_int;
            s.height = g.h as c_int;
            s.min_width = (g.cw + 2 * g.border) as c_int;
            s.min_height = (g.ch + 2 * g.border) as c_int;
            if self.fixed {
                s.flags |= xlib::PMaxSize;
                s.min_width = g.w as c_int;
                s.max_width = g.w as c_int;
                s.min_height = g.h as c_int;
                s.max_height = g.h as c_int;
            }
            if let Some((x, y, gravity)) = self.position {
                s.flags |= xlib::USPosition | xlib::PWinGravity;
                s.x = x;
                s.y = y;
                s.win_gravity = gravity;
            }
            let mut wm: xlib::XWMHints = std::mem::zeroed();
            wm.flags = xlib::InputHint;
            wm.input = xlib::True;
            let mut class = xlib::XClassHint {
                res_name: self.name.as_ptr().cast_mut(),
                res_class: self.class.as_ptr().cast_mut(),
            };
            xlib::XSetWMProperties(
                self.dpy,
                self.win,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                0,
                size,
                &mut wm,
                &mut class,
            );
            xlib::XFree(size.cast());
        }
    }

    pub fn set_pointer(&mut self, pointer: Pointer) {
        if pointer == self.pointer {
            return;
        }
        self.pointer = pointer;
        // SAFETY: the window and cursors are ours, on the open display.
        unsafe { xlib::XDefineCursor(self.dpy, self.win, self.pointers[pointer as usize]) };
    }

    /// The window title; `None` or empty puts back the default.
    pub fn set_title(&self, title: Option<&str>) {
        let title = title
            .filter(|t| !t.is_empty())
            .unwrap_or(&self.default_title);
        self.set_text(title, xlib::XSetWMName, self.atoms.net_wm_name);
    }

    pub fn set_icon_title(&self, title: &str) {
        let title = Some(title)
            .filter(|t| !t.is_empty())
            .unwrap_or(&self.default_title);
        self.set_text(title, xlib::XSetWMIconName, self.atoms.net_wm_icon_name);
    }

    /// Sets `text` with `set` (`XSetWMName` or `XSetWMIconName`) and as
    /// `net_atom`.
    fn set_text(
        &self,
        text: &str,
        set: unsafe extern "C" fn(*mut xlib::Display, Window, *mut xlib::XTextProperty),
        net_atom: Atom,
    ) {
        let text = cstring(text);
        let mut list = [text.as_ptr().cast_mut()];
        // SAFETY: `list` holds one valid string; the property's value is
        // allocated by Xlib and freed here.
        unsafe {
            let mut prop: xlib::XTextProperty = std::mem::zeroed();
            if xlib::Xutf8TextListToTextProperty(
                self.dpy,
                list.as_mut_ptr(),
                1,
                xlib::XUTF8StringStyle,
                &mut prop,
            ) != xlib::Success as c_int
            {
                return;
            }
            set(self.dpy, self.win, &mut prop);
            xlib::XSetTextProperty(self.dpy, self.win, &mut prop, net_atom);
            xlib::XFree(prop.value.cast());
        }
    }

    pub fn set_urgency(&self, urgent: bool) {
        // SAFETY: the hints come from Xlib and are freed here.
        unsafe {
            let h = xlib::XGetWMHints(self.dpy, self.win);
            if h.is_null() {
                return;
            }
            if urgent {
                (*h).flags |= xlib::XUrgencyHint;
            } else {
                (*h).flags &= !xlib::XUrgencyHint;
            }
            xlib::XSetWMHints(self.dpy, self.win, h);
            xlib::XFree(h.cast());
        }
    }

    pub fn bell(&self, volume: i32) {
        // SAFETY: plain call on our window.
        unsafe { xlib::XkbBell(self.dpy, self.win, volume, 0) };
    }

    pub fn set_event_mask(&mut self, mask: c_long) {
        if mask == self.event_mask {
            return;
        }
        self.event_mask = mask;
        // SAFETY: only `event_mask` is read, per the value mask.
        unsafe {
            let mut attrs: xlib::XSetWindowAttributes = std::mem::zeroed();
            attrs.event_mask = mask;
            xlib::XChangeWindowAttributes(self.dpy, self.win, xlib::CWEventMask, &mut attrs);
        }
    }

    pub fn event_mask(&self) -> c_long {
        self.event_mask
    }

    /// The key pressed, and the text it types, through the input method if
    /// there is one. `None` if the text didn't fit.
    pub fn lookup_key(&self, ev: &mut xlib::XKeyEvent) -> Option<(KeySym, Vec<u8>)> {
        let mut buf = [0u8; 64];
        let mut sym: KeySym = 0;
        // SAFETY: `ev` is a key event; `buf` is writable for its length.
        unsafe {
            let xic = (*self.ime).xic;
            if !xic.is_null() {
                let mut status = 0;
                let n = xlib::Xutf8LookupString(
                    xic,
                    ev,
                    buf.as_mut_ptr().cast(),
                    buf.len() as c_int,
                    &mut sym,
                    &mut status,
                );
                if status == xlib::XBufferOverflow {
                    let mut big = vec![0u8; n.max(0) as usize];
                    let n = xlib::Xutf8LookupString(
                        xic,
                        ev,
                        big.as_mut_ptr().cast(),
                        big.len() as c_int,
                        &mut sym,
                        &mut status,
                    );
                    if status == xlib::XBufferOverflow {
                        return None;
                    }
                    big.truncate(n.max(0) as usize);
                    return Some((sym, big));
                }
                Some((sym, buf[..n.max(0) as usize].to_vec()))
            } else {
                let n = xlib::XLookupString(
                    ev,
                    buf.as_mut_ptr().cast(),
                    buf.len() as c_int,
                    &mut sym,
                    ptr::null_mut(),
                );
                // Latin-1 without an input method; the terminal wants UTF-8.
                let text: String = buf[..n.max(0) as usize]
                    .iter()
                    .map(|&b| char::from(b))
                    .collect();
                Some((sym, text.into_bytes()))
            }
        }
    }

    pub fn set_ime_focus(&self, focused: bool) {
        // SAFETY: `ime` is ours; its IC is valid while non-null.
        unsafe {
            let xic = (*self.ime).xic;
            if xic.is_null() {
                return;
            }
            if focused {
                xlib::XSetICFocus(xic);
            } else {
                xlib::XUnsetICFocus(xic);
            }
        }
    }

    /// Tells the input method where the cursor is: st's `xximspot`.
    pub fn set_ime_spot(&self, x: usize, y: usize) {
        let (px, py) = self.geom.origin(x, y + 1);
        // SAFETY: `ime` is ours; the nested list points at its `spot`.
        unsafe {
            let ime = self.ime;
            if (*ime).xic.is_null() || (*ime).spotlist.is_null() {
                return;
            }
            (*ime).spot = xlib::XPoint {
                x: px as i16,
                y: py as i16,
            };
            xlib::XSetICValues(
                (*ime).xic,
                xlib::XNPreeditAttributes_0.as_ptr(),
                (*ime).spotlist,
                ptr::null_mut::<c_void>(),
            );
        }
    }
}

impl Drop for X {
    fn drop(&mut self) {
        // SAFETY: all of these are ours and the display is still open:
        // `conn` closes it after this, as the last field.
        unsafe {
            xlib::XUnregisterIMInstantiateCallback(
                self.dpy,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                Some(ime_instantiate),
                self.ime.cast(),
            );
            // Tear down XIC/XIM before reclaiming the Box, in case Xlib
            // runs the destroy callbacks through `self.ime`.
            if !(*self.ime).xic.is_null() {
                xlib::XDestroyIC((*self.ime).xic);
            }
            if !(*self.ime).xim.is_null() {
                xlib::XCloseIM((*self.ime).xim);
            }
            // `ime_destroyed` may have re-registered the callback.
            xlib::XUnregisterIMInstantiateCallback(
                self.dpy,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                Some(ime_instantiate),
                self.ime.cast(),
            );
            let ime = Box::from_raw(self.ime);
            if !ime.spotlist.is_null() {
                xlib::XFree(ime.spotlist);
            }
            XftDrawDestroy(self.draw);
            xlib::XFreePixmap(self.dpy, self.buf);
            xlib::XFreeGC(self.dpy, self.gc);
            for cursor in self.pointers {
                xlib::XFreeCursor(self.dpy, cursor);
            }
        }
    }
}

/// Where a visual keeps alpha in a pixel, if it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AlphaBits {
    shift: u32,
    /// Unshifted; 0 for no alpha channel.
    mask: c_ulong,
}

impl AlphaBits {
    const NONE: AlphaBits = AlphaBits { shift: 0, mask: 0 };

    /// `pixel` with its alpha bits set from 16-bit `alpha`.
    fn apply(self, pixel: c_ulong, alpha: u16) -> c_ulong {
        if self.mask == 0 {
            return pixel;
        }
        let a = c_ulong::from(alpha) >> (16 - self.mask.count_ones());
        (pixel & !(self.mask << self.shift)) | ((a & self.mask) << self.shift)
    }
}

/// A 32-bit TrueColor visual with an alpha channel, which a compositor
/// blends with what's behind the window.
///
/// # Safety
/// `dpy` is open.
unsafe fn argb_visual(
    dpy: *mut xlib::Display,
    screen: c_int,
) -> Option<(*mut xlib::Visual, AlphaBits)> {
    // SAFETY: per the contract; `info` is written by Xlib, and the format
    // belongs to Xrender.
    unsafe {
        let mut info: xlib::XVisualInfo = std::mem::zeroed();
        if xlib::XMatchVisualInfo(dpy, screen, 32, xlib::TrueColor, &mut info) == 0 {
            return None;
        }
        let format = XRenderFindVisualFormat(dpy, info.visual);
        if format.is_null() || (*format).direct.alphaMask == 0 {
            return None;
        }
        let d = (*format).direct;
        Some((
            info.visual,
            AlphaBits {
                shift: d.alpha as u32,
                mask: d.alphaMask as u16 as c_ulong,
            },
        ))
    }
}

/// `c`, which has straight alpha, as XRender takes it: premultiplied.
fn premultiplied(c: Rgba) -> XRenderColor {
    let mul = |v: u16| ((u32::from(v) * u32::from(c.a) + 0x7fff) / 0xffff) as u16;
    XRenderColor {
        red: mul(c.r),
        green: mul(c.g),
        blue: mul(c.b),
        alpha: c.a,
    }
}

/// # Safety
/// `dpy` is open, and `visual`, `cmap` and `alpha` go together.
unsafe fn xft_color(
    dpy: *mut xlib::Display,
    visual: *mut xlib::Visual,
    cmap: xlib::Colormap,
    alpha: AlphaBits,
    c: Rgba,
) -> XftColor {
    let value = premultiplied(c);
    // SAFETY: per the contract; on a TrueColor visual this can't fail.
    unsafe {
        let mut out: XftColor = std::mem::zeroed();
        XftColorAllocValue(dpy, visual, cmap, &value, &mut out);
        // Not every Xft sets the pixel's alpha bits, and the window
        // background is drawn with the pixel.
        out.pixel = alpha.apply(out.pixel, c.a);
        out
    }
}

/// The configured palette: names parsed by the server, the rest fixed.
/// The default background gets `bg_alpha`.
fn load_palette(
    dpy: *mut xlib::Display,
    cmap: xlib::Colormap,
    c: &Colors,
    bg_alpha: u16,
) -> Result<Palette, String> {
    let mut palette = Vec::with_capacity(PALETTE_LEN);
    for i in 0..PALETTE_LEN {
        let name = match i {
            0..8 => &c.normal[i],
            8..16 => &c.bright[i - 8],
            256 => &c.cursor,
            257 => &c.reverse_cursor,
            258 => &c.foreground,
            259 => &c.background,
            _ => {
                palette.push(fixed(i).expect("16-255 are fixed"));
                continue;
            }
        };
        let rgba =
            parse_color(dpy, cmap, name).ok_or_else(|| format!("can't allocate color {name:?}"))?;
        palette.push(rgba);
    }
    debug_assert_eq!(usize::from(DEFAULT_FG), 258);
    palette[usize::from(DEFAULT_BG)].a = bg_alpha;
    Ok(Palette {
        configured: palette.clone(),
        current: palette,
    })
}

/// An X color name or `#rrggbb`, as the server reads it.
pub fn parse_color(dpy: *mut xlib::Display, cmap: xlib::Colormap, name: &str) -> Option<Rgba> {
    let name = CString::new(name).ok()?;
    // SAFETY: `name` is NUL-terminated and `c` writable.
    unsafe {
        let mut c: xlib::XColor = std::mem::zeroed();
        (xlib::XParseColor(dpy, cmap, name.as_ptr(), &mut c) != 0)
            .then_some(Rgba::opaque(c.red, c.green, c.blue))
    }
}

impl X {
    pub fn parse_color(&self, name: &str) -> Option<Rgba> {
        parse_color(self.dpy, self.cmap, name)
    }
}

/// st's `ximopen`: opens the input method and the input context. False
/// if there's no input method yet.
///
/// # Safety
/// `ime` is the live `Ime` of an open display.
unsafe fn ime_open(ime: *mut Ime) -> bool {
    // SAFETY: per the contract. Xlib copies the callback structs.
    unsafe {
        let dpy = (*ime).dpy;
        let xim = xlib::XOpenIM(dpy, ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        if xim.is_null() {
            return false;
        }
        (*ime).xim = xim;
        let mut im_destroy = xlib::XIMCallback {
            client_data: ime.cast(),
            callback: Some(ime_destroyed),
        };
        if !xlib::XSetIMValues(
            xim,
            xlib::XNDestroyCallback_0.as_ptr(),
            &raw mut im_destroy,
            ptr::null_mut::<c_void>(),
        )
        .is_null()
        {
            eprintln!("rsterm: XSetIMValues: can't set XNDestroyCallback");
        }
        (*ime).spotlist = xlib::XVaCreateNestedList(
            0,
            xlib::XNSpotLocation_0.as_ptr(),
            &raw mut (*ime).spot,
            ptr::null_mut::<c_void>(),
        );
        if (*ime).xic.is_null() {
            let mut ic_destroy = xlib::XICCallback {
                client_data: ime.cast(),
                callback: Some(ic_destroyed),
            };
            (*ime).xic = xlib::XCreateIC(
                xim,
                xlib::XNInputStyle_0.as_ptr(),
                (xlib::XIMPreeditNothing | xlib::XIMStatusNothing) as c_ulong,
                xlib::XNClientWindow_0.as_ptr(),
                (*ime).win,
                xlib::XNDestroyCallback_0.as_ptr(),
                &raw mut ic_destroy,
                ptr::null_mut::<c_void>(),
            );
        }
        if (*ime).xic.is_null() {
            eprintln!("rsterm: XCreateIC: can't create an input context");
        }
        true
    }
}

/// An input method server has started: use it.
unsafe extern "C" fn ime_instantiate(
    dpy: *mut xlib::Display,
    client: xlib::XPointer,
    _: xlib::XPointer,
) {
    // SAFETY: `client` is the `Ime` registered with this callback, which
    // lives until it's unregistered.
    unsafe {
        if ime_open(client.cast()) {
            xlib::XUnregisterIMInstantiateCallback(
                dpy,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                Some(ime_instantiate),
                client,
            );
        }
    }
}

/// The input method server went away: wait for another.
unsafe extern "C" fn ime_destroyed(_: xlib::XIM, client: xlib::XPointer, _: xlib::XPointer) {
    // SAFETY: as `ime_instantiate`.
    unsafe {
        let ime: *mut Ime = client.cast();
        (*ime).xim = ptr::null_mut();
        xlib::XRegisterIMInstantiateCallback(
            (*ime).dpy,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            Some(ime_instantiate),
            client,
        );
        if !(*ime).spotlist.is_null() {
            xlib::XFree((*ime).spotlist);
            (*ime).spotlist = ptr::null_mut();
        }
    }
}

unsafe extern "C" fn ic_destroyed(
    _: xlib::XIC,
    client: xlib::XPointer,
    _: xlib::XPointer,
) -> xlib::Bool {
    // SAFETY: as `ime_instantiate`.
    unsafe { (*client.cast::<Ime>()).xic = ptr::null_mut() };
    xlib::True
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: Geom = Geom {
        w: 0,
        h: 0,
        cw: 7,
        ch: 15,
        border: 2,
    };

    #[test]
    fn cells_fit_inside_the_border() {
        let (w, h) = G.for_cells(80, 24);
        assert_eq!((w, h), (564, 364));
        assert_eq!(Geom { w, h, ..G }.cells(), (80, 24));
        assert_eq!(
            Geom {
                w: w + 6,
                h: h + 14,
                ..G
            }
            .cells(),
            (80, 24)
        );
        assert_eq!(Geom { w: 3, h: 3, ..G }.cells(), (1, 1));
    }

    /// `G` sized for 80 × 24 cells.
    fn fitted() -> Geom {
        let (w, h) = G.for_cells(80, 24);
        Geom { w, h, ..G }
    }

    #[test]
    fn points_map_to_cells_inside_the_grid() {
        let g = fitted();
        assert_eq!(g.cell_at(0, 0, 80, 24), (0, 0));
        assert_eq!(g.cell_at(2 + 7, 2 + 15, 80, 24), (1, 1));
        assert_eq!(g.cell_at(2 + 6, 2 + 14, 80, 24), (0, 0));
        // Past the grid, as in the slack a resize leaves: the last cell.
        assert_eq!(g.cell_at(10_000, 10_000, 80, 24), (79, 23));
        assert_eq!(g.cell_at(-50, -50, 80, 24), (0, 0));
    }

    #[test]
    fn spare_pixels_go_right_and_bottom() {
        let g = fitted();
        assert_eq!(g.grid_origin(), (2, 2));
        assert_eq!(g.origin(1, 1), (2 + 7, 2 + 15));
        // 6 and 13 pixels short of another cell: the grid stays put.
        let g = Geom {
            w: g.w + 6,
            h: g.h + 13,
            ..g
        };
        assert_eq!(g.cells(), (80, 24));
        assert_eq!(g.grid_origin(), (2, 2));
        assert_eq!(g.origin(1, 1), (2 + 7, 2 + 15));
        assert_eq!(g.cell_at(2 + 7, 2 + 15, 80, 24), (1, 1));
        assert_eq!(g.cell_at(2 + 6, 2 + 14, 80, 24), (0, 0));
        // Not even one cell fits: still `border` in.
        let g = Geom { w: 3, h: 3, ..g };
        assert_eq!(g.grid_origin(), (2, 2));
    }

    #[test]
    fn alpha_goes_in_the_pixel() {
        let argb = AlphaBits {
            shift: 24,
            mask: 0xff,
        };
        assert_eq!(argb.apply(0x00ff_0000, 0x8000), 0x80ff_0000);
        assert_eq!(argb.apply(0x7fff_0000, 0xffff), 0xffff_0000);
        assert_eq!(AlphaBits::NONE.apply(0x00ff_0000, 0x8000), 0x00ff_0000);
    }

    #[test]
    fn colors_are_premultiplied() {
        let c = premultiplied(Rgba {
            r: 0xffff,
            g: 0x8000,
            b: 0,
            a: 0x8000,
        });
        assert_eq!(
            (c.red, c.green, c.blue, c.alpha),
            (0x8000, 0x4000, 0, 0x8000)
        );
        let c = premultiplied(Rgba::opaque(0x1234, 0xffff, 1));
        assert_eq!(
            (c.red, c.green, c.blue, c.alpha),
            (0x1234, 0xffff, 1, 0xffff)
        );
    }
}
