//! The terminal proper: st.c without the tty. The program's output goes in
//! through [`Term::feed`]; the screen, modes and selection come out for the
//! X frontend to draw. Everything that leaves the terminal (replies to the
//! program, titles, the bell, colors, the printer) goes through a [`Host`],
//! so all of this runs without a display or a pty.
//!
//! Lines that scroll off the top of the main screen go into a history the
//! view can scroll back through. Rows keep st's `WRAP` mark on their last
//! cell, which is what tells a wrapped line from a hard one, so a resize
//! can rejoin and rewrap them.

mod csi;
mod hyperlink;
mod image;
mod osc;
mod reflow;
mod screen;
mod scrollback;
mod selection;
mod sixel;
mod url;
mod utf8;

#[cfg(test)]
mod tests;

use std::collections::VecDeque;

use bitflags::bitflags;
use unicode_width::UnicodeWidthChar;

use crate::config::{Config, CursorShape};

pub use image::Image;
pub use selection::{SelectionKind, Snap};

use csi::Csi;
use osc::StrSeq;
use selection::Selection;

/// Palette entries past the 256 SGR can pick, numbered as in st's
/// `config.h`. OSC 4 can address them too.
pub const CURSOR_COLOR: u16 = 256;
pub const REVERSE_CURSOR_COLOR: u16 = 257;
pub const DEFAULT_FG: u16 = 258;
pub const DEFAULT_BG: u16 = 259;
pub const PALETTE_LEN: usize = 260;

/// Where the terminal's effects go: the X window and the tty.
pub trait Host {
    /// Bytes for the program: replies to its queries, and input passed
    /// through [`Term::send`].
    fn tty_write(&mut self, bytes: &[u8]);
    /// The printer: `-o`'s file or stdout.
    fn print(&mut self, bytes: &[u8]);
    fn bell(&mut self);
    /// `None` puts back the default.
    fn set_title(&mut self, title: Option<&str>);
    fn set_icon_title(&mut self, title: &str);
    /// OSC 52. Only called when `allow_window_ops` is on.
    fn set_clipboard(&mut self, text: &str);
    /// Sets palette entry `index` (below [`PALETTE_LEN`]) to the X color
    /// `name`, or for `None` back to the configured color. False if `name`
    /// isn't a color.
    fn set_color(&mut self, index: usize, name: Option<&str>) -> bool;
    /// Palette entry `index` (below [`PALETTE_LEN`]) as 8-bit RGB.
    fn color(&self, index: usize) -> [u8; 3];
    /// Every palette entry back to the configured colors.
    fn reset_colors(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Color {
    /// A palette entry: below [`PALETTE_LEN`].
    Index(u16),
    Rgb(u8, u8, u8),
}

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Attr: u16 {
        const BOLD = 1 << 0;
        const FAINT = 1 << 1;
        const ITALIC = 1 << 2;
        const UNDERLINE = 1 << 3;
        const BLINK = 1 << 4;
        const REVERSE = 1 << 5;
        const INVISIBLE = 1 << 6;
        const STRUCK = 1 << 7;
        /// On a row's last cell: the line goes on in the next row.
        const WRAP = 1 << 8;
        /// The first half of a double-width character...
        const WIDE = 1 << 9;
        /// ...and the second, which holds no character of its own.
        const WDUMMY = 1 << 10;
    }
}

/// What SGR 0 clears: everything but the layout bits.
const SGR_ATTRS: Attr = Attr::WRAP
    .union(Attr::WIDE)
    .union(Attr::WDUMMY)
    .complement();

/// View rows `top..=bot` moved up `n` rows, or down `-n`, since last
/// drawn. What's drawn of them can be moved the same way instead of drawn
/// again: the rows' dirty marks moved with them, and those that came in
/// are marked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scroll {
    pub top: usize,
    pub bot: usize,
    pub n: isize,
}

impl Scroll {
    /// Where what was drawn at row `y` is after the move. Rows the move
    /// draws over or leaves behind are dirty, so it's only right for what
    /// moves or stays put.
    pub fn follow(&self, y: usize) -> usize {
        let n = self.n.unsigned_abs();
        if self.n > 0 && (self.top + n..=self.bot).contains(&y) {
            y - n
        } else if self.n < 0 && (self.top..=self.bot - n).contains(&y) {
            y + n
        } else {
            y
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    /// `'\0'` in a `WDUMMY` cell.
    pub c: char,
    pub attr: Attr,
    pub fg: Color,
    pub bg: Color,
    /// The OSC 8 hyperlink it's part of; 0 for none. See `hyperlink`.
    pub link: u16,
    /// The image it shows part of, for [`Term::image`]; 0 for none. See
    /// `image`.
    pub img: u16,
    /// Which of the image's tiles: see [`Image::tile_cell`].
    pub tile: u16,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            c: ' ',
            attr: Attr::empty(),
            fg: Color::Index(DEFAULT_FG),
            bg: Color::Index(DEFAULT_BG),
            link: 0,
            img: 0,
            tile: 0,
        }
    }
}

bitflags! {
    /// Modes the program sets that the frontend acts on: st's `win.mode`
    /// bits that st.c sets.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct WinMode: u32 {
        const APP_KEYPAD = 1 << 0;
        const MOUSE_BUTTON = 1 << 1;
        const MOUSE_MOTION = 1 << 2;
        const REVERSE = 1 << 3;
        const KBD_LOCK = 1 << 4;
        const HIDE_CURSOR = 1 << 5;
        const APP_CURSOR = 1 << 6;
        const MOUSE_SGR = 1 << 7;
        const EIGHT_BIT = 1 << 8;
        const FOCUS = 1 << 9;
        const MOUSE_X10 = 1 << 10;
        const MOUSE_MANY = 1 << 11;
        const BRACKETED_PASTE = 1 << 12;
        const MOUSE = Self::MOUSE_BUTTON.bits() | Self::MOUSE_MOTION.bits()
            | Self::MOUSE_X10.bits() | Self::MOUSE_MANY.bits();
    }
}

bitflags! {
    /// st's `term.mode`.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    struct Mode: u8 {
        const WRAP = 1 << 0;
        const INSERT = 1 << 1;
        const ALTSCREEN = 1 << 2;
        const CRLF = 1 << 3;
        const ECHO = 1 << 4;
        const PRINT = 1 << 5;
        const UTF8 = 1 << 6;
    }
}

bitflags! {
    /// Where in an escape sequence the parser is.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    struct Esc: u8 {
        const START = 1 << 0;
        const CSI = 1 << 1;
        /// DCS, OSC, PM, APC.
        const STR = 1 << 2;
        const ALTCHARSET = 1 << 3;
        /// A string sequence was ended; ST or BEL acts on it.
        const STR_END = 1 << 4;
        const TEST = 1 << 5;
        const UTF8 = 1 << 6;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Charset {
    /// DEC special graphics: line drawing.
    Graphic0,
    #[default]
    Usa,
}

#[derive(Clone, Copy, Debug, Default)]
struct Cursor {
    /// What gets written: attributes, colors and hyperlink. `c` is unused.
    pen: Cell,
    x: usize,
    y: usize,
    /// The last column was written: the next character wraps first.
    wrap_next: bool,
    /// DECOM: positions count from the scroll region's top.
    origin: bool,
}

/// The config the terminal uses.
#[derive(Clone, Debug)]
struct Settings {
    tab_spaces: usize,
    allow_alt_screen: bool,
    allow_window_ops: bool,
    vt_iden: Vec<u8>,
    word_delimiters: Vec<char>,
    scrollback_lines: usize,
}

pub struct Term {
    cols: usize,
    rows: usize,
    screen: Vec<Vec<Cell>>,
    /// The other screen: main while `ALTSCREEN`, else alternate.
    alt: Vec<Vec<Cell>>,
    /// Lines gone off the top of the main screen, oldest first, each
    /// `cols` wide. At most `scrollback_lines`.
    hist: VecDeque<Vec<Cell>>,
    /// How many lines have gone into `hist`, which numbers the main
    /// screen's first row. Lines keep their numbers as they scroll into
    /// history, so a selection holds on to its text.
    hist_total: i64,
    /// How many lines the view is scrolled back into `hist`; 0 shows the
    /// screen.
    view: usize,
    /// Per row of the view: changed since last drawn.
    dirty: Vec<bool>,
    /// How rows moved since last drawn, in order.
    scrolls: Vec<Scroll>,
    c: Cursor,
    /// DECSC's cursors, for the main and the alternate screen.
    saved: [Cursor; 2],
    /// Scroll region, inclusive.
    top: usize,
    bot: usize,
    mode: Mode,
    win_mode: WinMode,
    cursor_shape: CursorShape,
    esc: Esc,
    /// G0–G3, and which is in use.
    trantbl: [Charset; 4],
    charset: usize,
    /// Which of G0–G3 an `ESC ( ) * +` is setting.
    icharset: usize,
    tabs: Vec<bool>,
    /// The last character printed, for REP; `None` after a control.
    lastc: Option<char>,
    csi: Csi,
    strseq: StrSeq,
    sel: Selection,
    /// The URL or hyperlink under the pointer, underlined.
    hover: Option<url::Hover>,
    /// The URIs of OSC 8 hyperlinks, which cells refer to by number.
    links: hyperlink::Links,
    /// The images cells show part of, by number.
    images: image::Images,
    /// A cell's width and height in pixels; 0 until the frontend says.
    cell_size: (usize, usize),
    /// An incomplete UTF-8 sequence from the end of the last `feed`.
    partial: Vec<u8>,
    /// SGR has turned blinking on: cells only get `BLINK` from the pen.
    pen_blinked: bool,
    settings: Settings,
}

impl Term {
    /// st's `tnew`.
    pub fn new(cols: usize, rows: usize, config: &Config) -> Term {
        let mut term = Term {
            cols: 0,
            rows: 0,
            screen: Vec::new(),
            alt: Vec::new(),
            hist: VecDeque::new(),
            hist_total: 0,
            view: 0,
            dirty: Vec::new(),
            scrolls: Vec::new(),
            c: Cursor::default(),
            saved: [Cursor::default(); 2],
            top: 0,
            bot: 0,
            mode: Mode::empty(),
            win_mode: WinMode::empty(),
            cursor_shape: config.cursor_shape,
            esc: Esc::empty(),
            trantbl: [Charset::Usa; 4],
            charset: 0,
            icharset: 0,
            tabs: Vec::new(),
            lastc: None,
            csi: Csi::default(),
            strseq: StrSeq::default(),
            sel: Selection::default(),
            hover: None,
            links: hyperlink::Links::default(),
            images: image::Images::default(),
            cell_size: (0, 0),
            partial: Vec::new(),
            pen_blinked: false,
            settings: Settings {
                tab_spaces: config.tab_spaces as usize,
                allow_alt_screen: config.allow_alt_screen,
                allow_window_ops: config.allow_window_ops,
                vt_iden: config.vt_iden.as_bytes().to_vec(),
                word_delimiters: config.word_delimiters.chars().collect(),
                scrollback_lines: config.scrollback_lines as usize,
            },
        };
        assert!(term.settings.tab_spaces > 0, "tab_spaces is validated");
        term.resize(cols, rows);
        term.reset();
        term
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Row `y` of the view: the screen, or history when scrolled back.
    pub fn row(&self, y: usize) -> &[Cell] {
        self.line(self.view_top() + y as i64)
            .expect("the view is within history and the screen")
    }

    /// Where the cursor is drawn, on the screen: never the second half of a
    /// wide character. The view only shows it when not scrolled back.
    pub fn cursor(&self) -> (usize, usize) {
        let (x, y) = (self.c.x, self.c.y);
        if x > 0 && self.screen[y][x].attr.contains(Attr::WDUMMY) {
            (x - 1, y)
        } else {
            (x, y)
        }
    }

    pub fn cursor_shape(&self) -> CursorShape {
        self.cursor_shape
    }

    pub fn win_mode(&self) -> WinMode {
        self.win_mode
    }

    /// Row `y` changed since the last call; clears the mark.
    pub fn take_dirty(&mut self, y: usize) -> bool {
        std::mem::take(&mut self.dirty[y])
    }

    /// How rows moved since the last call, to be moved on what's drawn
    /// before the dirty rows are drawn.
    pub fn take_scrolls(&mut self) -> Vec<Scroll> {
        std::mem::take(&mut self.scrolls)
    }

    /// Marks every row to be drawn again. Nothing drawn is kept, so there's
    /// no moving it.
    pub fn redraw(&mut self) {
        self.scrolls.clear();
        self.dirty_view(0, self.rows as i64 - 1);
    }

    /// Any cell in view blinks: st's `tattrset`, for the blink timer. Asked
    /// on every draw, so it doesn't look unless something ever blinked.
    pub fn blinks(&self) -> bool {
        self.pen_blinked
            && (0..self.rows).any(|y| self.row(y).iter().any(|c| c.attr.contains(Attr::BLINK)))
    }

    /// Marks the rows in view with any of `attr` to be drawn again.
    pub fn dirty_attr(&mut self, attr: Attr) {
        for y in 0..self.rows {
            if self.row(y).iter().any(|c| c.attr.intersects(attr)) {
                self.dirty[y] = true;
            }
        }
    }

    /// Every cell: both screens' and history's.
    fn cells(&self) -> impl Iterator<Item = &Cell> {
        self.screen
            .iter()
            .chain(&self.alt)
            .chain(&self.hist)
            .flatten()
    }

    fn cells_mut(&mut self) -> impl Iterator<Item = &mut Cell> {
        (self.screen.iter_mut())
            .chain(&mut self.alt)
            .chain(&mut self.hist)
            .flatten()
    }

    /// The program's output. An incomplete UTF-8 sequence at the end is
    /// kept for the next call.
    pub fn feed(&mut self, bytes: &[u8], host: &mut dyn Host) {
        if self.partial.is_empty() {
            let n = self.write(bytes, false, host);
            self.partial.extend_from_slice(&bytes[n..]);
        } else {
            let mut buf = std::mem::take(&mut self.partial);
            buf.extend_from_slice(bytes);
            let n = self.write(&buf, false, host);
            buf.drain(..n);
            self.partial = buf;
        }
    }

    /// st's `ttywrite`: input for the program, typed or pasted. Shown on
    /// screen too in local echo mode (`may_echo`), and with CRLF mode on
    /// every CR goes out as CR LF.
    pub fn send(&mut self, bytes: &[u8], may_echo: bool, host: &mut dyn Host) {
        if may_echo && self.mode.contains(Mode::ECHO) {
            self.write(bytes, true, host);
        }
        if !self.mode.contains(Mode::CRLF) {
            host.tty_write(bytes);
            return;
        }
        for (i, chunk) in bytes.split(|&b| b == b'\r').enumerate() {
            if i > 0 {
                host.tty_write(b"\r\n");
            }
            if !chunk.is_empty() {
                host.tty_write(chunk);
            }
        }
    }

    /// The `toggle_printer` shortcut: print mode on or off.
    pub fn toggle_printer(&mut self) {
        self.mode.toggle(Mode::PRINT);
    }

    /// Print mode on: everything the program writes is copied to the
    /// printer. `-o` starts with it on.
    pub fn start_printing(&mut self) {
        self.mode.insert(Mode::PRINT);
    }

    /// The `print_screen` shortcut.
    pub fn print_screen(&mut self, host: &mut dyn Host) {
        self.dump(host);
    }

    /// The `print_selection` shortcut.
    pub fn print_selection(&mut self, host: &mut dyn Host) {
        self.dump_selection(host);
    }

    /// st's `twrite`: runs `buf` through the terminal and returns how much
    /// of it was used; only an incomplete UTF-8 sequence is left over.
    /// `show_ctrl` makes control characters visible, as `^C` and `^[[`.
    fn write(&mut self, buf: &[u8], show_ctrl: bool, host: &mut dyn Host) -> usize {
        let mut n = 0;
        while n < buf.len() {
            let (mut u, len) = if self.mode.contains(Mode::UTF8) {
                match utf8::decode(&buf[n..]) {
                    (_, 0) => break,
                    decoded => decoded,
                }
            } else {
                (char::from(buf[n]), 1)
            };
            n += len;
            if show_ctrl && is_control(u) {
                if u as u32 & 0x80 != 0 {
                    u = char::from(u as u8 & 0x7f);
                    self.put(b'^'.into(), host);
                    self.put(b'['.into(), host);
                } else if !matches!(u, '\n' | '\r' | '\t') {
                    u = char::from(u as u8 ^ 0x40);
                    self.put(b'^'.into(), host);
                }
            }
            self.put(u, host);
        }
        n
    }

    /// st's `tputc`: one character of output.
    fn put(&mut self, u: char, host: &mut dyn Host) {
        let control = is_control(u);
        let mut encoded = [0; 4];
        let (bytes, width): (&[u8], usize) = if (u as u32) < 127 || !self.mode.contains(Mode::UTF8)
        {
            // Outside UTF-8 mode, `u` is a byte.
            encoded[0] = u as u32 as u8;
            (&encoded[..1], 1)
        } else {
            let width = if control { 0 } else { u.width().unwrap_or(1) };
            (u.encode_utf8(&mut encoded).as_bytes(), width)
        };

        if self.mode.contains(Mode::PRINT) {
            host.print(bytes);
        }

        // A string sequence takes everything up to its terminator: BEL,
        // CAN, SUB, ESC or any C1 control.
        if self.esc.contains(Esc::STR) {
            if matches!(u, '\x07' | '\x18' | '\x1a' | '\x1b') || is_c1(u) {
                self.esc.remove(Esc::START | Esc::STR);
                self.esc.insert(Esc::STR_END);
            } else {
                self.str_push(bytes);
                return;
            }
        }

        // Controls act at once, even inside a sequence.
        if control {
            // In UTF-8 mode C1 controls are ignored.
            if self.mode.contains(Mode::UTF8) && is_c1(u) {
                return;
            }
            self.control_code(u as u8, host);
            if self.esc.is_empty() {
                self.lastc = None;
            }
            return;
        }

        if self.esc.contains(Esc::START) {
            if self.esc.contains(Esc::CSI) {
                if self.csi.push(u) {
                    self.esc = Esc::empty();
                    self.csi.parse();
                    self.csi_handle(host);
                }
                return;
            } else if self.esc.contains(Esc::UTF8) {
                match u {
                    'G' => self.mode.insert(Mode::UTF8),
                    '@' => self.mode.remove(Mode::UTF8),
                    _ => {}
                }
            } else if self.esc.contains(Esc::ALTCHARSET) {
                match u {
                    '0' => self.trantbl[self.icharset] = Charset::Graphic0,
                    'B' => self.trantbl[self.icharset] = Charset::Usa,
                    _ => warn(format_args!("unhandled charset: ESC ( {u}")),
                }
            } else if self.esc.contains(Esc::TEST) {
                if u == '8' {
                    self.decaln();
                }
            } else if !self.esc_handle(u, host) {
                // The sequence goes on.
                return;
            }
            self.esc = Esc::empty();
            return;
        }

        self.print_char(u, width);
    }

    /// Puts a printable character at the cursor and moves it on.
    fn print_char(&mut self, u: char, width: usize) {
        let (x, y) = (self.c.x, self.c.y);
        if self.selected_on_screen(x, y) {
            self.selection_clear();
        }

        if self.mode.contains(Mode::WRAP) && self.c.wrap_next {
            self.screen[y][x].attr.insert(Attr::WRAP);
            self.new_line(true);
        }

        let (x, y) = (self.c.x, self.c.y);
        if self.mode.contains(Mode::INSERT) && x + width < self.cols {
            let row = &mut self.screen[y];
            row.copy_within(x..self.cols - width, x + width);
            row[x].attr.remove(Attr::WIDE);
        }

        if self.c.x + width > self.cols {
            if self.mode.contains(Mode::WRAP) {
                self.new_line(true);
            } else {
                self.move_to(self.cols as i64 - width as i64, self.c.y as i64);
            }
        }

        let (x, y) = (self.c.x, self.c.y);
        self.set_char(u, self.c.pen, x, y);
        self.lastc = Some(u);

        if width == 2 {
            let row = &mut self.screen[y];
            row[x].attr.insert(Attr::WIDE);
            if x + 1 < self.cols {
                if row[x + 1].attr.contains(Attr::WIDE) && x + 2 < self.cols {
                    row[x + 2].c = ' ';
                    row[x + 2].attr.remove(Attr::WDUMMY);
                }
                row[x + 1].c = '\0';
                row[x + 1].attr = Attr::WDUMMY;
                row[x + 1].link = row[x].link;
                row[x + 1].img = 0;
            }
        }
        if x + width < self.cols {
            self.move_to((x + width) as i64, y as i64);
        } else {
            self.c.wrap_next = true;
        }
    }

    /// st's `tcontrolcode`: C0 and, outside UTF-8 mode, C1 controls.
    fn control_code(&mut self, ascii: u8, host: &mut dyn Host) {
        match ascii {
            b'\t' => return self.put_tab(1),
            0x08 => return self.move_to(self.c.x as i64 - 1, self.c.y as i64),
            b'\r' => return self.move_to(0, self.c.y as i64),
            // FF, VT, LF.
            0x0c | 0x0b | b'\n' => return self.new_line(self.mode.contains(Mode::CRLF)),
            0x07 => {
                if self.esc.contains(Esc::STR_END) {
                    // xterm accepts BEL as a string terminator.
                    self.str_handle(host);
                } else {
                    host.bell();
                }
            }
            0x1b => {
                self.csi.clear();
                self.esc.remove(Esc::CSI | Esc::ALTCHARSET | Esc::TEST);
                self.esc.insert(Esc::START);
                return;
            }
            // SO and SI: locking shifts 1 and 0.
            0x0e | 0x0f => {
                self.charset = 1 - (ascii - 0x0e) as usize;
                return;
            }
            // SUB, then as CAN: cancels the sequence.
            0x1a | 0x18 => {
                if ascii == 0x1a {
                    self.set_char('?', self.c.pen, self.c.x, self.c.y);
                }
                self.csi.clear();
                self.esc = Esc::empty();
                // Drops any half-decoded image.
                self.strseq = StrSeq::default();
            }
            // ENQ, NUL, XON, XOFF, DEL: ignored.
            0x05 | 0x00 | 0x11 | 0x13 | 0x7f => return,
            // NEL
            0x85 => self.new_line(true),
            // HTS
            0x88 => self.tabs[self.c.x] = true,
            // DECID
            0x9a => {
                let iden = self.settings.vt_iden.clone();
                self.send(&iden, false, host);
            }
            // DCS, OSC, PM, APC.
            0x90 | 0x9d | 0x9e | 0x9f => {
                let kind = match ascii {
                    0x90 => b'P',
                    0x9d => b']',
                    0x9e => b'^',
                    _ => b'_',
                };
                self.str_start(kind);
                return;
            }
            // The other C0 and C1 controls do nothing.
            _ => {}
        }
        // Only CAN, SUB, BEL and C1 controls end a string sequence.
        self.esc.remove(Esc::STR_END | Esc::STR);
    }

    /// st's `eschandle`: the character after ESC. False while the sequence
    /// goes on.
    fn esc_handle(&mut self, u: char, host: &mut dyn Host) -> bool {
        if u != '\\' && self.esc.contains(Esc::STR_END) {
            // The string sequence was cut short; a half-decoded image can be
            // big.
            self.strseq.drop_body();
        }
        match u {
            '[' => {
                self.esc.insert(Esc::CSI);
                return false;
            }
            '#' => {
                self.esc.insert(Esc::TEST);
                return false;
            }
            '%' => {
                self.esc.insert(Esc::UTF8);
                return false;
            }
            // DCS, APC, PM, OSC, and the old title sequence.
            'P' | '_' | '^' | ']' | 'k' => {
                self.str_start(u as u8);
                return false;
            }
            // LS2, LS3: locking shifts 2 and 3.
            'n' | 'o' => self.charset = 2 + (u as usize - 'n' as usize),
            // Which of G0–G3 the next character sets.
            '(' | ')' | '*' | '+' => {
                self.icharset = u as usize - '(' as usize;
                self.esc.insert(Esc::ALTCHARSET);
                return false;
            }
            // IND
            'D' => {
                if self.c.y == self.bot {
                    self.scroll_up(self.top, 1, true);
                } else {
                    self.move_to(self.c.x as i64, self.c.y as i64 + 1);
                }
            }
            // NEL
            'E' => self.new_line(true),
            // HTS
            'H' => self.tabs[self.c.x] = true,
            // RI
            'M' => {
                if self.c.y == self.top {
                    self.scroll_down(self.top, 1);
                } else {
                    self.move_to(self.c.x as i64, self.c.y as i64 - 1);
                }
            }
            // DECID
            'Z' => {
                let iden = self.settings.vt_iden.clone();
                self.send(&iden, false, host);
            }
            // RIS
            'c' => {
                self.reset();
                host.set_title(None);
                host.reset_colors();
                self.win_mode
                    .remove(WinMode::HIDE_CURSOR | WinMode::BRACKETED_PASTE);
            }
            // DECPAM, DECPNM
            '=' => self.win_mode.insert(WinMode::APP_KEYPAD),
            '>' => self.win_mode.remove(WinMode::APP_KEYPAD),
            // DECSC, DECRC
            '7' => self.cursor_save(),
            '8' => self.cursor_load(),
            // ST
            '\\' => {
                if self.esc.contains(Esc::STR_END) {
                    self.str_handle(host);
                }
            }
            _ => warn(format_args!("unknown sequence ESC {u:?}")),
        }
        true
    }
}

/// C0 controls and DEL.
fn is_c0(u: char) -> bool {
    matches!(u, '\0'..='\x1f' | '\x7f')
}

fn is_c1(u: char) -> bool {
    matches!(u, '\u{80}'..='\u{9f}')
}

fn is_control(u: char) -> bool {
    is_c0(u) || is_c1(u)
}

/// st's `erresc` messages: what the terminal didn't understand.
fn warn(msg: std::fmt::Arguments) {
    eprintln!("rsterm: erresc: {msg}");
}
