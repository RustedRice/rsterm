//! CSI sequences: `ESC [ [?] <arg> [;<arg>...] <final>`.

use std::fmt;

use super::sixel::{MAX_SIDE, REGISTERS};
use super::{Attr, Color, DEFAULT_BG, DEFAULT_FG, Host, Mode, SGR_ATTRS, Term, WinMode, warn};
use crate::config::CursorShape;

/// Longest sequence kept; a longer one is cut off and run as is.
const BUF_SIZE: usize = 128 * 4;
const MAX_ARGS: usize = 16;

#[derive(Clone, Debug, Default)]
pub(super) struct Csi {
    buf: Vec<u8>,
    /// Began with `?`.
    private: bool,
    /// Missing arguments are 0, which most sequences read as their default.
    args: [i32; MAX_ARGS],
    narg: usize,
    /// The final byte and the one after it, or 0.
    mode: [u8; 2],
}

impl Csi {
    /// Resets for the next sequence, keeping the buffer's capacity.
    pub(super) fn clear(&mut self) {
        self.buf.clear();
        self.private = false;
        self.args = [0; MAX_ARGS];
        self.narg = 0;
        self.mode = [0; 2];
    }

    /// Adds a character; true once the sequence is complete. As in st,
    /// only the low byte of a non-ASCII character is kept.
    pub(super) fn push(&mut self, u: char) -> bool {
        self.buf.push(u as u32 as u8);
        ('\x40'..='\x7e').contains(&u) || self.buf.len() >= BUF_SIZE - 1
    }

    /// st's `csiparse`. Arguments are split on `;`, or on `:` if that is
    /// the first separator.
    pub(super) fn parse(&mut self) {
        let buf = &self.buf;
        let mut p = 0;
        self.narg = 0;
        if buf.first() == Some(&b'?') {
            self.private = true;
            p = 1;
        }
        let mut sep = b';';
        while p < buf.len() {
            let (v, len) = strtol(&buf[p..]);
            self.args[self.narg] = v;
            self.narg += 1;
            p += len;
            if sep == b';' && buf.get(p) == Some(&b':') {
                sep = b':';
            }
            if buf.get(p) != Some(&sep) || self.narg == MAX_ARGS {
                break;
            }
            p += 1;
        }
        self.mode = [
            buf.get(p).copied().unwrap_or(0),
            buf.get(p + 1).copied().unwrap_or(0),
        ];
    }

    fn arg(&self, i: usize) -> i64 {
        self.args[i].into()
    }

    /// Argument `i`, or `default` if it's 0 or missing.
    fn arg_or(&self, i: usize, default: i64) -> i64 {
        match self.args[i] {
            0 => default,
            v => v.into(),
        }
    }
}

impl fmt::Display for Csi {
    /// The sequence, for messages.
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "ESC[{}", self.buf.escape_ascii())
    }
}

/// C's `strtol` in base 10: the value and how many bytes it took, (0, 0)
/// when there's no number. Out of `i32` range is -1, where st had `long`.
pub(super) fn strtol(s: &[u8]) -> (i32, usize) {
    let mut i = s
        .iter()
        .take_while(|b| matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r'))
        .count();
    let negative = match s.get(i) {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    let digits = s[i..].iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return (0, 0);
    }
    let v = s[i..i + digits].iter().fold(0i64, |v, d| {
        v.saturating_mul(10).saturating_add(i64::from(d - b'0'))
    });
    let v = if negative { -v } else { v };
    (i32::try_from(v).unwrap_or(-1), i + digits)
}

impl Term {
    /// st's `csihandle`.
    pub(super) fn csi_handle(&mut self, host: &mut dyn Host) {
        let (x, y) = (self.c.x as i64, self.c.y as i64);
        let (cols, rows) = (self.cols as i64, self.rows as i64);
        let csi = &self.csi;
        match csi.mode[0] {
            // ICH
            b'@' => self.insert_blank(csi.arg_or(0, 1)),
            // CUU
            b'A' => self.move_to(x, y - csi.arg_or(0, 1)),
            // CUD, VPR
            b'B' | b'e' => self.move_to(x, y + csi.arg_or(0, 1)),
            // MC: media copy, to the printer.
            b'i' => match csi.arg(0) {
                0 => self.dump(host),
                1 => self.dump_line(self.c.y, host),
                2 => self.dump_selection(host),
                4 => self.mode.remove(Mode::PRINT),
                5 => self.mode.insert(Mode::PRINT),
                _ => {}
            },
            // DA
            b'c' => {
                if csi.arg(0) == 0 {
                    let iden = self.settings.vt_iden.clone();
                    self.send(&iden, false, host);
                }
            }
            // REP: the last character again, n times.
            b'b' => {
                let n = csi.arg(0).clamp(1, 65535);
                if let Some(c) = self.lastc {
                    for _ in 0..n {
                        self.put(c, host);
                    }
                }
            }
            // CUF, HPR
            b'C' | b'a' => self.move_to(x + csi.arg_or(0, 1), y),
            // CUB
            b'D' => self.move_to(x - csi.arg_or(0, 1), y),
            // CNL
            b'E' => self.move_to(0, y + csi.arg_or(0, 1)),
            // CPL
            b'F' => self.move_to(0, y - csi.arg_or(0, 1)),
            // TBC
            b'g' => match csi.arg(0) {
                0 => self.tabs[self.c.x] = false,
                3 => self.tabs.fill(false),
                _ => self.csi_unknown(),
            },
            // CHA, HPA
            b'G' | b'`' => self.move_to(csi.arg_or(0, 1) - 1, y),
            // CUP, HVP
            b'H' | b'f' => self.move_abs(csi.arg_or(1, 1) - 1, csi.arg_or(0, 1) - 1),
            // CHT
            b'I' => self.put_tab(csi.arg_or(0, 1)),
            // ED
            b'J' => match csi.arg(0) {
                0 => {
                    self.clear_region(x, y, cols - 1, y);
                    if y < rows - 1 {
                        self.clear_region(0, y + 1, cols - 1, rows - 1);
                    }
                }
                1 => {
                    if y > 0 {
                        self.clear_region(0, 0, cols - 1, y - 1);
                    }
                    self.clear_region(0, y, x, y);
                }
                2 => self.clear_region(0, 0, cols - 1, rows - 1),
                _ => self.csi_unknown(),
            },
            // EL
            b'K' => match csi.arg(0) {
                0 => self.clear_region(x, y, cols - 1, y),
                1 => self.clear_region(0, y, x, y),
                2 => self.clear_region(0, y, cols - 1, y),
                _ => {}
            },
            // XTSMGRAPHICS
            b'S' if csi.private => {
                let (item, action) = (csi.arg(0), csi.arg(1));
                self.graphics_attr(item, action, host);
            }
            // SU
            b'S' => self.scroll_up(self.top, csi.arg_or(0, 1), false),
            // SD
            b'T' => self.scroll_down(self.top, csi.arg_or(0, 1)),
            // IL
            b'L' => self.insert_blank_line(csi.arg_or(0, 1)),
            // RM, SM
            b'l' | b'h' => {
                let (private, set) = (csi.private, csi.mode[0] == b'h');
                let (args, n) = (csi.args, csi.narg);
                self.set_modes(private, set, &args[..n]);
            }
            // DL
            b'M' => self.delete_line(csi.arg_or(0, 1)),
            // ECH
            b'X' => self.clear_region(x, y, x + csi.arg_or(0, 1) - 1, y),
            // DCH
            b'P' => self.delete_char(csi.arg_or(0, 1)),
            // CBT
            b'Z' => self.put_tab(-csi.arg_or(0, 1)),
            // VPA
            b'd' => self.move_abs(x, csi.arg_or(0, 1) - 1),
            // SGR
            b'm' => {
                let (args, n) = (csi.args, csi.narg);
                self.set_attrs(&args[..n]);
            }
            // DSR
            b'n' => match csi.arg(0) {
                5 => self.send(b"\x1b[0n", false, host),
                6 => {
                    let cpr = format!("\x1b[{};{}R", y + 1, x + 1);
                    self.send(cpr.as_bytes(), false, host);
                }
                _ => self.csi_unknown(),
            },
            // DECSTBM
            b'r' => {
                if csi.private {
                    self.csi_unknown();
                } else {
                    self.set_scroll(csi.arg_or(0, 1) - 1, csi.arg_or(1, rows) - 1);
                    self.move_abs(0, 0);
                }
            }
            // DECSC, as ANSI.SYS
            b's' => self.cursor_save(),
            // XTWINOPS, only the size reports: they reveal nothing that
            // TIOCGWINSZ doesn't, so `allow_window_ops` doesn't gate them.
            b't' if !csi.private => {
                let op = csi.arg(0);
                self.window_report(op, host);
            }
            // DECRC, as ANSI.SYS
            b'u' => {
                if csi.private {
                    self.csi_unknown();
                } else {
                    self.cursor_load();
                }
            }
            // DECSCUSR
            b' ' if csi.mode[1] == b'q' => match csi.arg(0) {
                0..=2 => self.cursor_shape = CursorShape::Block,
                3 | 4 => self.cursor_shape = CursorShape::Underline,
                5 | 6 => self.cursor_shape = CursorShape::Bar,
                // An st extension.
                7 => self.cursor_shape = CursorShape::Snowman,
                _ => self.csi_unknown(),
            },
            _ => self.csi_unknown(),
        }
    }

    /// The `CSI t` size reports. Pixel sizes need the cell size, so
    /// they're not answered until it's known.
    fn window_report(&mut self, op: i64, host: &mut dyn Host) {
        let (cw, ch) = self.cell_size;
        let (cols, rows) = (self.cols, self.rows);
        let reply = match op {
            // The text area, in pixels.
            14 if cw > 0 && ch > 0 => format!("\x1b[4;{};{}t", rows * ch, cols * cw),
            // A cell, in pixels.
            16 if cw > 0 && ch > 0 => format!("\x1b[6;{ch};{cw}t"),
            // The text area, in cells.
            18 => format!("\x1b[8;{rows};{cols}t"),
            14 | 16 => return,
            _ => return self.csi_unknown(),
        };
        self.send(reply.as_bytes(), false, host);
    }

    /// XTSMGRAPHICS: what sixel images may use. Item 1 is the number of
    /// color registers and 2 the largest image; neither can be changed,
    /// so setting either fails. Actions: 1 read, 2 reset, 3 set, 4 read
    /// the maximum.
    fn graphics_attr(&mut self, item: i64, action: i64, host: &mut dyn Host) {
        // Status: 0 success, 1 bad item, 2 bad action, 3 failure.
        let reply = match (item, action) {
            (1, 1 | 4) => format!("\x1b[?1;0;{REGISTERS}S"),
            (2, 1) => {
                // As xterm: what fits on the screen. Wider images are
                // cut; taller ones scroll, but programs size to this.
                let (cw, ch) = self.cell_size;
                let width = (self.cols * cw).min(MAX_SIDE);
                let height = (self.rows * ch).min(MAX_SIDE);
                format!("\x1b[?2;0;{width};{height}S")
            }
            (2, 4) => format!("\x1b[?2;0;{MAX_SIDE};{MAX_SIDE}S"),
            (1 | 2, 2 | 3) => format!("\x1b[?{item};3;0S"),
            (1 | 2, _) => format!("\x1b[?{item};2;0S"),
            _ => format!("\x1b[?{item};1;0S"),
        };
        self.send(reply.as_bytes(), false, host);
    }

    fn csi_unknown(&self) {
        warn(format_args!("unknown csi {}", self.csi));
    }

    /// st's `tsetmode`: SM and RM, and DECSET and DECRST if `private`.
    fn set_modes(&mut self, private: bool, set: bool, args: &[i32]) {
        for &arg in args {
            if !private {
                match arg {
                    0 => {}
                    2 => self.win_mode.set(WinMode::KBD_LOCK, set),
                    // IRM
                    4 => self.mode.set(Mode::INSERT, set),
                    // SRM: off is local echo.
                    12 => self.mode.set(Mode::ECHO, !set),
                    // LNM
                    20 => self.mode.set(Mode::CRLF, set),
                    _ => warn(format_args!("unknown set/reset mode {arg}")),
                }
                continue;
            }
            let mouse = |term: &mut Term, mode| {
                term.win_mode.remove(WinMode::MOUSE);
                term.win_mode.set(mode, set);
            };
            match arg {
                // DECCKM
                1 => self.win_mode.set(WinMode::APP_CURSOR, set),
                // DECSCNM
                5 => {
                    if self.win_mode.contains(WinMode::REVERSE) != set {
                        self.win_mode.toggle(WinMode::REVERSE);
                        self.redraw();
                    }
                }
                // DECOM
                6 => {
                    self.c.origin = set;
                    self.move_abs(0, 0);
                }
                // DECAWM
                7 => self.mode.set(Mode::WRAP, set),
                // Ignored: error, DECANM, DECCOLM, DECSCLM, DECARM, DECPFF,
                // DECPEX, DECNRCM, cursor blink.
                0 | 2 | 3 | 4 | 8 | 18 | 19 | 42 | 12 => {}
                // DECTCEM
                25 => self.win_mode.set(WinMode::HIDE_CURSOR, !set),
                9 => mouse(self, WinMode::MOUSE_X10),
                1000 => mouse(self, WinMode::MOUSE_BUTTON),
                1002 => mouse(self, WinMode::MOUSE_MOTION),
                1003 => mouse(self, WinMode::MOUSE_MANY),
                1004 => self.win_mode.set(WinMode::FOCUS, set),
                1006 => self.win_mode.set(WinMode::MOUSE_SGR, set),
                1034 => self.win_mode.set(WinMode::EIGHT_BIT, set),
                // The alternate screen; 1049 saves and restores the cursor
                // around it, as xterm.
                47 | 1047 | 1049 => {
                    if !self.settings.allow_alt_screen {
                        continue;
                    }
                    let save_load = |term: &mut Term| {
                        if set {
                            term.cursor_save();
                        } else {
                            term.cursor_load();
                        }
                    };
                    if arg == 1049 {
                        save_load(self);
                    }
                    let alt = self.alt_screen();
                    if alt {
                        self.clear_region(0, 0, self.cols as i64 - 1, self.rows as i64 - 1);
                    }
                    if set != alt {
                        self.swap_screen();
                    }
                    if arg == 1049 {
                        save_load(self);
                    }
                }
                // As DECSC and DECRC.
                1048 => {
                    if set {
                        self.cursor_save();
                    } else {
                        self.cursor_load();
                    }
                }
                2004 => self.win_mode.set(WinMode::BRACKETED_PASTE, set),
                // Mouse modes left out on purpose, as in st: 1001 can hang
                // the terminal, 1005 confuses programs that don't do UTF-8,
                // and 1015 can be mistaken for other sequences.
                1001 | 1005 | 1015 => {}
                _ => warn(format_args!("unknown private set/reset mode {arg}")),
            }
        }
    }

    /// st's `tsetattr`: SGR.
    fn set_attrs(&mut self, args: &[i32]) {
        let pen = &mut self.c.pen;
        let mut i = 0;
        while i < args.len() {
            match args[i] {
                0 => {
                    pen.attr.remove(SGR_ATTRS);
                    pen.fg = Color::Index(DEFAULT_FG);
                    pen.bg = Color::Index(DEFAULT_BG);
                }
                1 => pen.attr.insert(Attr::BOLD),
                2 => pen.attr.insert(Attr::FAINT),
                3 => pen.attr.insert(Attr::ITALIC),
                4 => pen.attr.insert(Attr::UNDERLINE),
                // Slow and rapid.
                5 | 6 => pen.attr.insert(Attr::BLINK),
                7 => pen.attr.insert(Attr::REVERSE),
                8 => pen.attr.insert(Attr::INVISIBLE),
                9 => pen.attr.insert(Attr::STRUCK),
                22 => pen.attr.remove(Attr::BOLD | Attr::FAINT),
                23 => pen.attr.remove(Attr::ITALIC),
                24 => pen.attr.remove(Attr::UNDERLINE),
                25 => pen.attr.remove(Attr::BLINK),
                27 => pen.attr.remove(Attr::REVERSE),
                28 => pen.attr.remove(Attr::INVISIBLE),
                29 => pen.attr.remove(Attr::STRUCK),
                38 => {
                    if let Some(c) = extended_color(args, &mut i) {
                        pen.fg = c;
                    }
                }
                39 => pen.fg = Color::Index(DEFAULT_FG),
                48 => {
                    if let Some(c) = extended_color(args, &mut i) {
                        pen.bg = c;
                    }
                }
                49 => pen.bg = Color::Index(DEFAULT_BG),
                // Underline color: not supported, but its arguments are
                // skipped.
                58 => {
                    extended_color(args, &mut i);
                }
                a @ 30..=37 => pen.fg = Color::Index((a - 30) as u16),
                a @ 40..=47 => pen.bg = Color::Index((a - 40) as u16),
                a @ 90..=97 => pen.fg = Color::Index((a - 90 + 8) as u16),
                a @ 100..=107 => pen.bg = Color::Index((a - 100 + 8) as u16),
                a => warn(format_args!("unknown gfx attr {a} in {}", self.csi)),
            }
            i += 1;
        }
        self.pen_blinked |= self.c.pen.attr.contains(Attr::BLINK);
    }
}

/// st's `tdefcolor`: the color after a 38, 48 or 58 at `args[*i]`, either
/// `5;<index>` or `2;<r>;<g>;<b>`. Moves `i` past what it used.
fn extended_color(args: &[i32], i: &mut usize) -> Option<Color> {
    let arg = |n: usize| args.get(n).copied().unwrap_or(0);
    let byte = |v: i32| u8::try_from(v).ok();
    match arg(*i + 1) {
        2 => {
            if *i + 4 >= args.len() {
                warn(format_args!("wrong number of parameters for 38;2"));
                return None;
            }
            let (r, g, b) = (arg(*i + 2), arg(*i + 3), arg(*i + 4));
            *i += 4;
            let rgb = byte(r).zip(byte(g)).zip(byte(b));
            if rgb.is_none() {
                warn(format_args!("bad rgb color ({r},{g},{b})"));
            }
            rgb.map(|((r, g), b)| Color::Rgb(r, g, b))
        }
        5 => {
            if *i + 2 >= args.len() {
                warn(format_args!("wrong number of parameters for 38;5"));
                return None;
            }
            *i += 2;
            let index = byte(args[*i]);
            if index.is_none() {
                warn(format_args!("bad color index {}", args[*i]));
            }
            index.map(|n| Color::Index(n.into()))
        }
        // 0 (implementation defined), 1 (transparent), 3 (CMY), 4 (CMYK).
        _ => {
            warn(format_args!("unknown color type {}", arg(*i + 1)));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csi_parsing() {
        let parsed = |s: &str| {
            let mut csi = Csi::default();
            for c in s.chars() {
                csi.push(c);
            }
            csi.parse();
            (csi.private, csi.args[..csi.narg].to_vec(), csi.mode)
        };
        assert_eq!(parsed("1;2H"), (false, vec![1, 2], [b'H', 0]));
        assert_eq!(parsed("?1049h"), (true, vec![1049], [b'h', 0]));
        assert_eq!(parsed(";5H"), (false, vec![0, 5], [b'H', 0]));
        assert_eq!(parsed("m"), (false, vec![0], [b'm', 0]));
        assert_eq!(parsed("2 q"), (false, vec![2], *b" q"));
        assert_eq!(
            parsed("38:2:1:2:3m"),
            (false, vec![38, 2, 1, 2, 3], [b'm', 0])
        );
        assert_eq!(parsed("99999999999A"), (false, vec![-1], [b'A', 0]));
        let many = "1;".repeat(20) + "m";
        assert_eq!(parsed(&many).1.len(), 16);
    }
}
