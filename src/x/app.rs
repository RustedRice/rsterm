//! The event loop and the X event handlers: st's `run`, `kpress`,
//! `bpress`, `brelease`, `bmotion`, `focus`, `cmessage`, `resize`,
//! `cresize`, `draw` and the shortcut functions. This is where the window,
//! the terminal and the tty meet.

use std::borrow::Cow;
use std::ffi::{CStr, c_short};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::process::ExitStatusExt;
use std::process::{self, ExitCode};
use std::thread;
use std::time::{Duration, Instant};

use x11::xlib::{self, XEvent};

use crate::args::Args;
use crate::bindings::{Action, MOD1, acts_on_release};
use crate::config::Config;
use crate::term::{Attr, Host, SelectionKind, Snap, Term, WinMode};
use crate::tty::{Printer, Program, Tty, WinSize};

use super::color::Rgba;
use super::draw::Frame;
use super::keys::{self, KeyModes};
use super::mouse::{MouseEvent, MouseReporter};
use super::selection::Paste;
use super::window::{self, Pointer, X};

/// Most bytes read from the tty at a time.
const READ_SIZE: usize = 8192;

/// Runs the terminal until the program exits or the window is closed.
pub fn run(args: &Args, config: Config) -> Result<ExitCode, String> {
    window::init_locale();
    let (cols, rows) = (config.cols as usize, config.rows as usize);
    let mut term = Term::new(cols, rows, &config);
    let printer = Printer::open(args.io.as_deref())?;
    if args.io.is_some() {
        term.start_printing();
    }
    let mut x = X::open(&config, args, cols, rows)?;

    // As st: the program starts once the window is up, at its real size.
    let (mut w, mut h) = (x.geom.w, x.geom.h);
    loop {
        let ev = x.wait_event();
        match ev.get_type() {
            // SAFETY: the union member matching the event's type.
            xlib::ConfigureNotify => {
                (w, h) = unsafe {
                    (
                        ev.configure.width.max(1) as u32,
                        ev.configure.height.max(1) as u32,
                    )
                }
            }
            xlib::MapNotify => break,
            _ => {}
        }
    }

    let tty = match &args.line {
        Some(line) => Tty::open_line(line, &config.stty_args, &args.command)?,
        None => {
            let mut program = Program::new(&args.command, &config)?;
            program
                .env
                .push(("WINDOWID".into(), x.win.to_string().into()));
            Tty::spawn(&program, size_of(&x, cols, rows))?
        }
    };
    let mut app = App {
        term,
        x,
        tty,
        printer,
        mouse: MouseReporter::default(),
        focused: false,
        visible: false,
        blink_hidden: false,
        numlock: true,
        old_cursor: (0, 0),
        clicks: [None; 2],
        default_font_size: 0.0,
        pointer: None,
        url_click: None,
        error: None,
        config,
    };
    app.default_font_size = app.x.fonts.size;
    app.resize(w, h);
    app.event_loop()
}

fn size_of(x: &X, cols: usize, rows: usize) -> WinSize {
    let g = &x.geom;
    WinSize {
        cols: cols as u16,
        rows: rows as u16,
        width: (cols as u32 * g.cw) as u16,
        height: (rows as u32 * g.ch) as u16,
    }
}

struct App {
    config: Config,
    term: Term,
    x: X,
    tty: Tty,
    printer: Printer,
    mouse: MouseReporter,
    /// st's `MODE_FOCUSED`, `MODE_VISIBLE`, `MODE_BLINK` and
    /// `MODE_NUMLOCK`: window state the terminal doesn't know about.
    focused: bool,
    visible: bool,
    blink_hidden: bool,
    numlock: bool,
    /// Where the cursor was last drawn, to draw over it when it moves.
    old_cursor: (usize, usize),
    /// The last two Button1 presses, newest first: double and triple
    /// clicks.
    clicks: [Option<Instant>; 2],
    /// The font's own size, which `zoom_reset` goes back to.
    default_font_size: f64,
    /// Where the pointer is in the window, and the modifiers held.
    pointer: Option<(i32, i32, u32)>,
    /// A Button1 press on a URL, at that cell: released there without
    /// dragging off, it opens the URL.
    url_click: Option<((usize, usize), String)>,
    /// Something went wrong where it couldn't be returned: the loop stops.
    error: Option<String>,
}

/// The terminal's way out: to the tty, the printer and the window.
struct Out<'a> {
    x: &'a mut X,
    tty: &'a mut Tty,
    printer: &'a mut Printer,
    error: &'a mut Option<String>,
    focused: bool,
    bell_volume: i32,
}

impl Host for Out<'_> {
    fn tty_write(&mut self, bytes: &[u8]) {
        if let Err(e) = self.tty.write(bytes) {
            self.error.get_or_insert(format!("write error on tty: {e}"));
        }
    }

    fn print(&mut self, bytes: &[u8]) {
        self.printer.write(bytes);
    }

    fn bell(&mut self) {
        if !self.focused {
            self.x.set_urgency(true);
        }
        if self.bell_volume != 0 {
            self.x.bell(self.bell_volume);
        }
    }

    fn set_title(&mut self, title: Option<&str>) {
        self.x.set_title(title);
    }

    fn set_icon_title(&mut self, title: &str) {
        self.x.set_icon_title(title);
    }

    fn set_clipboard(&mut self, text: &str) {
        // As st: both PRIMARY and CLIPBOARD.
        self.x.set_primary(text.into(), xlib::CurrentTime);
        self.x.copy_to_clipboard();
    }

    fn set_color(&mut self, index: usize, name: Option<&str>) -> bool {
        let palette = &self.x.palette;
        let Some(rgba) = name.map_or(Some(palette.configured[index]), |n| self.x.parse_color(n))
        else {
            return false;
        };
        // The new color is opaque; the slot keeps its alpha.
        let slot = &mut self.x.palette.current[index];
        *slot = Rgba { a: slot.a, ..rgba };
        true
    }

    fn color(&self, index: usize) -> [u8; 3] {
        self.x.palette.current[index].rgb8()
    }

    fn reset_colors(&mut self) {
        let p = &mut self.x.palette;
        p.current.clone_from(&p.configured);
    }
}

impl App {
    /// Runs `f` on the terminal with the way out it needs.
    fn with_term<R>(&mut self, f: impl FnOnce(&mut Term, &mut dyn Host) -> R) -> R {
        let mut out = Out {
            x: &mut self.x,
            tty: &mut self.tty,
            printer: &mut self.printer,
            error: &mut self.error,
            focused: self.focused,
            bell_volume: self.config.bell_volume,
        };
        f(&mut self.term, &mut out)
    }

    /// Input for the program; shown too in local echo mode if `may_echo`.
    fn send(&mut self, bytes: &[u8], may_echo: bool) {
        self.with_term(|t, h| t.send(bytes, may_echo, h));
    }

    fn event_loop(&mut self) -> Result<ExitCode, String> {
        let mut buf = vec![0; READ_SIZE];
        // `None` waits for ever.
        let mut timeout: Option<Duration> = None;
        // When output or an event first asked for a draw that hasn't
        // happened yet.
        let mut draw_requested: Option<Instant> = None;
        let mut last_blink: Option<Instant> = None;
        // Reads stop at a hangup; the child's exit, which comes next,
        // ends the loop.
        let mut tty_open = true;
        let min_latency = self.config.min_latency;
        let max_latency = self.config.max_latency;

        loop {
            if self.x.pending() {
                timeout = Some(Duration::ZERO);
            }
            // A hung-up tty polls ready for ever: leave it out.
            let tty_fd = if tty_open {
                self.tty.fd().as_raw_fd()
            } else {
                -1
            };
            let tty_events = libc::POLLIN
                | if self.tty.wants_write() {
                    libc::POLLOUT
                } else {
                    0
                };
            let mut fds = [
                pollfd(self.x.fd(), libc::POLLIN),
                pollfd(tty_fd, tty_events),
                pollfd(-1, 0),
            ];
            let nfds = if let Some(child) = self.tty.child_fd() {
                fds[2] = pollfd(child.as_raw_fd(), libc::POLLIN);
                3
            } else {
                2
            };
            poll(&mut fds[..nfds], timeout).map_err(|e| format!("poll: {e}"))?;
            let now = Instant::now();

            if nfds == 3 && fds[2].revents != 0 {
                return self.child_exited();
            }
            let tty_ready = fds[1].revents;
            let mut got_output = false;
            if tty_ready & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                match self.tty.read(&mut buf) {
                    Ok(0) => {
                        if self.tty.child_fd().is_none() {
                            // A serial line hung up: nothing to wait for.
                            return Ok(ExitCode::SUCCESS);
                        }
                        tty_open = false;
                    }
                    Ok(n) => {
                        self.with_term(|t, h| t.feed(&buf[..n], h));
                        got_output = true;
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(format!("couldn't read from shell: {e}")),
                }
            }
            if tty_ready & libc::POLLOUT != 0 {
                self.tty
                    .flush()
                    .map_err(|e| format!("write error on tty: {e}"))?;
            }

            let mut got_event = false;
            while let Some(mut ev) = self.x.next_event() {
                got_event = true;
                if let Some(code) = self.handle(&mut ev) {
                    return Ok(code);
                }
            }
            if let Some(e) = self.error.take() {
                return Err(e);
            }
            // To cut flicker and tearing, wait a little for more before
            // drawing: min_latency to start with, less and less as more
            // keeps coming, and never more than max_latency all told. Typing
            // gets low latency, `cat huge.txt` the most, and animations stay
            // in step.
            if got_output || got_event {
                let since = *draw_requested.get_or_insert(now);
                let waited = ms(now - since);
                let wait = (max_latency - waited) / max_latency * min_latency;
                if wait > 0.0 {
                    timeout = Some(Duration::from_secs_f64(wait / 1000.0));
                    continue;
                }
            }

            // Idle, or waited long enough: draw.
            timeout = None;
            let blink = f64::from(self.config.blink_timeout);
            if blink > 0.0 && self.term.blinks() {
                let mut wait = blink - last_blink.map_or(f64::INFINITY, |t| ms(now - t));
                if wait <= 0.0 {
                    // After a long pause, start in the shown phase.
                    if -wait > blink {
                        self.blink_hidden = true;
                    }
                    self.blink_hidden = !self.blink_hidden;
                    self.term.dirty_attr(Attr::BLINK);
                    last_blink = Some(now);
                    wait = blink;
                }
                timeout = Some(Duration::from_secs_f64(wait / 1000.0));
            }
            self.draw();
            self.x.flush();
            draw_requested = None;
        }
    }

    /// The program exited: so does rsterm, as st, failing if it did.
    fn child_exited(&mut self) -> Result<ExitCode, String> {
        let status = self
            .tty
            .try_wait()
            .map_err(|e| format!("waiting for the child: {e}"))?
            .ok_or("the child's pidfd fired but it hasn't exited")?;
        match (status.code(), status.signal()) {
            (Some(0), _) => Ok(ExitCode::SUCCESS),
            (Some(code), _) => Err(format!("child exited with status {code}")),
            (_, Some(sig)) => Err(format!("child terminated due to signal {sig}")),
            _ => Err(format!("child ended: {status}")),
        }
    }

    /// One X event. `Some` to exit with that code.
    fn handle(&mut self, ev: &mut XEvent) -> Option<ExitCode> {
        // SAFETY: each arm reads the union member matching the type.
        unsafe {
            match ev.get_type() {
                xlib::KeyPress => self.key_press(&mut ev.key),
                xlib::ClientMessage => return self.client_message(&ev.client_message),
                xlib::ConfigureNotify => {
                    let (w, h) = (
                        ev.configure.width.max(1) as u32,
                        ev.configure.height.max(1) as u32,
                    );
                    if (w, h) != (self.x.geom.w, self.x.geom.h) {
                        self.resize(w, h);
                    }
                }
                xlib::VisibilityNotify => {
                    self.visible = ev.visibility.state != xlib::VisibilityFullyObscured;
                }
                xlib::UnmapNotify => self.visible = false,
                xlib::Expose => self.term.redraw(),
                xlib::FocusIn | xlib::FocusOut => {
                    if ev.focus_change.mode != xlib::NotifyGrab {
                        self.focus(ev.get_type() == xlib::FocusIn);
                    }
                }
                xlib::MotionNotify => {
                    let m = &ev.motion;
                    self.pointer = Some((m.x, m.y, m.state));
                    self.motion(m.x, m.y, m.state, m.time);
                }
                xlib::LeaveNotify => self.pointer = None,
                xlib::ButtonPress | xlib::ButtonRelease => {
                    let b = &ev.button;
                    self.pointer = Some((b.x, b.y, b.state));
                    self.button(b, ev.get_type() == xlib::ButtonPress);
                }
                xlib::SelectionNotify => {
                    if let Some(p) = self.x.selection_notify(&ev.selection) {
                        self.paste(p);
                    }
                }
                xlib::PropertyNotify => {
                    if let Some(p) = self.x.property_notify(&ev.property) {
                        self.paste(p);
                    }
                }
                xlib::SelectionClear => {
                    let sel = ev.selection_clear.selection;
                    if sel == xlib::XA_PRIMARY {
                        self.term.selection_clear();
                    }
                    self.x.clear_selection(sel);
                }
                xlib::SelectionRequest => self.x.selection_request(&ev.selection_request),
                _ => {}
            }
        }
        None
    }

    fn key_press(&mut self, ev: &mut xlib::XKeyEvent) {
        if self.term.win_mode().contains(WinMode::KBD_LOCK) {
            return;
        }
        let Some((sym, mut text)) = self.x.lookup_key(ev) else {
            return;
        };
        if let Some(action) = self.config.keys.key(sym, ev.state).cloned()
            // No history on the alternate screen: the key is the program's.
            && !(action.scrolls() && self.term.alt_screen())
        {
            self.action(action);
            return;
        }
        let mode = self.term.win_mode();
        let modes = KeyModes {
            app_keypad: mode.contains(WinMode::APP_KEYPAD),
            app_cursor: mode.contains(WinMode::APP_CURSOR),
            numlock: self.numlock,
        };
        if let Some(seq) = keys::sequence(sym, ev.state, modes) {
            self.type_in(seq);
            return;
        }
        if text.is_empty() {
            return;
        }
        // Alt and one key: ESC and the key, or with mode 1034 the key with
        // its eighth bit set.
        if let [b] = text[..]
            && ev.state & MOD1 != 0
        {
            if !mode.contains(WinMode::EIGHT_BIT) {
                text.insert(0, 0x1b);
            } else if b < 0x7f {
                text = char::from(b | 0x80).to_string().into_bytes();
            }
        }
        self.type_in(&text);
    }

    /// Typed input: it goes to the program, and the view back to the
    /// screen.
    fn type_in(&mut self, bytes: &[u8]) {
        self.term.scroll_view(i64::MIN);
        self.send(bytes, true);
    }

    fn action(&mut self, action: Action) {
        match action {
            Action::SendBreak => {
                if let Err(e) = self.tty.send_break() {
                    eprintln!("rsterm: send break: {e}");
                }
            }
            Action::TogglePrinter => self.term.toggle_printer(),
            Action::PrintScreen => self.with_term(|t, h| t.print_screen(h)),
            Action::PrintSelection => self.with_term(|t, h| t.print_selection(h)),
            Action::ZoomIn => self.zoom(self.x.fonts.size + 1.0),
            Action::ZoomOut => self.zoom(self.x.fonts.size - 1.0),
            Action::ZoomReset => {
                if self.default_font_size > 0.0 {
                    self.zoom(self.default_font_size);
                }
            }
            Action::ClipboardCopy => self.x.copy_to_clipboard(),
            Action::ClipboardPaste => self.x.request_paste(true),
            Action::SelectionPaste => self.x.request_paste(false),
            Action::Numlock => self.numlock = !self.numlock,
            Action::Send(s) => self.type_in(s.as_bytes()),
            Action::ScrollUp(n) => self.scroll(n.into()),
            Action::ScrollDown(n) => self.scroll(-i64::from(n)),
            Action::ScrollPageUp => self.scroll(self.term.rows() as i64),
            Action::ScrollPageDown => self.scroll(-(self.term.rows() as i64)),
            Action::ScrollToTop => self.scroll(i64::MAX),
            Action::ScrollToBottom => self.scroll(-i64::MAX),
        }
    }

    /// Scrolls the view `lines` back into history, or forward when
    /// negative. The alternate screen has no history; there it's ^Y or ^E
    /// per line, at most a page, which scroll less and vim, as st's wheel
    /// did.
    fn scroll(&mut self, lines: i64) {
        if !self.term.alt_screen() {
            self.term.scroll_view(lines);
            return;
        }
        let key: &[u8] = if lines > 0 { b"\x19" } else { b"\x05" };
        let n = lines.unsigned_abs().min(self.term.rows() as u64) as usize;
        self.send(&key.repeat(n), true);
    }

    /// The font at pixel size `size`. As st, a size of 1 or less means the
    /// font's own size, which `zoom_reset` then goes back to.
    fn zoom(&mut self, size: f64) {
        let size = Some(size).filter(|&s| s > 1.0);
        if let Err(e) = self.x.reload_fonts(&self.config.font, size) {
            eprintln!("rsterm: {e}");
            return;
        }
        if size.is_none() {
            self.default_font_size = self.x.fonts.size;
        }
        let (w, h) = (self.x.geom.w, self.x.geom.h);
        self.resize(w, h);
        self.x.set_hints();
    }

    /// The window is `w` × `h`: as many cells as fit. st's `cresize`.
    fn resize(&mut self, w: u32, h: u32) {
        self.x.geom.w = w;
        self.x.geom.h = h;
        let (cols, rows) = self.x.geom.cells();
        self.term.resize(cols, rows);
        // Zooming changes it too, which comes through here.
        let g = &self.x.geom;
        self.term.set_cell_size(g.cw as usize, g.ch as usize);
        let reverse = self.term.win_mode().contains(WinMode::REVERSE);
        self.x.resize(w, h, reverse);
        self.term.redraw();
        if let Err(e) = self.tty.resize(size_of(&self.x, cols, rows)) {
            eprintln!("rsterm: couldn't set window size: {e}");
        }
    }

    fn focus(&mut self, focused: bool) {
        self.x.set_ime_focus(focused);
        self.focused = focused;
        if focused {
            self.x.set_urgency(false);
        }
        if self.term.win_mode().contains(WinMode::FOCUS) {
            self.send(if focused { b"\x1b[I" } else { b"\x1b[O" }, false);
        }
    }

    fn client_message(&mut self, ev: &xlib::XClientMessageEvent) -> Option<ExitCode> {
        const XEMBED_FOCUS_IN: std::ffi::c_long = 4;
        const XEMBED_FOCUS_OUT: std::ffi::c_long = 5;
        let data = ev.data.as_longs();
        if ev.message_type == self.x.atoms.xembed && ev.format == 32 {
            match data[1] {
                XEMBED_FOCUS_IN => self.focus(true),
                XEMBED_FOCUS_OUT => self.focus(false),
                _ => {}
            }
        } else if ev.format == 32 && data[0] as xlib::Atom == self.x.atoms.wm_delete {
            if let Err(e) = self.tty.hangup() {
                eprintln!("rsterm: hangup: {e}");
            }
            return Some(ExitCode::SUCCESS);
        }
        None
    }

    /// The program has the mouse, and `state` doesn't hold the modifiers
    /// that take it back.
    fn mouse_reported(&self, state: u32) -> bool {
        self.term.win_mode().intersects(WinMode::MOUSE)
            && state & self.config.force_mouse_mod.0 == 0
    }

    fn cell_at(&self, x: i32, y: i32) -> (usize, usize) {
        self.x
            .geom
            .cell_at(x, y, self.term.cols(), self.term.rows())
    }

    fn button(&mut self, ev: &xlib::XButtonEvent, press: bool) {
        let button = ev.button;
        let mev = if press {
            MouseEvent::Press(button)
        } else {
            MouseEvent::Release(button)
        };
        self.mouse.track(mev);
        if self.mouse_reported(ev.state) {
            let at = self.cell_at(ev.x, ev.y);
            if let Some(report) = self.mouse.report(mev, at, ev.state, self.term.win_mode()) {
                self.send(&report, false);
            }
            return;
        }

        let force = self.config.force_mouse_mod.0;
        if let Some(action) = self
            .config
            .mouse
            .button_forced(button, ev.state, force)
            .cloned()
        {
            // A bound button only does its action, on press or release.
            if acts_on_release(button) != press {
                self.action(action);
            }
            return;
        }
        if button != 1 {
            return;
        }
        if press {
            let now = Instant::now();
            let within = |t: Option<Instant>, ms: u32| {
                t.is_some_and(|t| now - t <= Duration::from_millis(ms.into()))
            };
            let snap = if within(self.clicks[1], self.config.triple_click_timeout) {
                Snap::Line
            } else if within(self.clicks[0], self.config.double_click_timeout) {
                Snap::Word
            } else {
                Snap::None
            };
            self.clicks = [Some(now), self.clicks[0]];
            let (col, row) = self.cell_at(ev.x, ev.y);
            self.term.selection_start(col, row, snap);
            self.url_click = None;
            if snap == Snap::None && !self.config.url_opener.is_empty() {
                self.url_click = self.term.url_at(col, row).map(|url| ((col, row), url));
            }
        } else {
            self.select(ev.x, ev.y, ev.state, ev.time, true);
            if let Some((at, url)) = self.url_click.take()
                && at == self.cell_at(ev.x, ev.y)
            {
                self.open_url(&url);
            }
        }
    }

    /// Runs `url_opener` on `url`, without waiting for it.
    fn open_url(&self, url: &str) {
        let opener = &self.config.url_opener;
        match process::Command::new(opener)
            .arg(&*local_file_uri(url, &hostname()))
            .stdin(process::Stdio::null())
            .spawn()
        {
            // Reaped on the side, so it doesn't linger as a zombie.
            Ok(mut child) => drop(thread::spawn(move || child.wait())),
            Err(e) => eprintln!("rsterm: can't run {opener:?}: {e}"),
        }
    }

    /// The cell under the pointer, when it's on a URL a click would open.
    fn url_pointer(&self) -> Option<(usize, usize)> {
        let (x, y, state) = self.pointer?;
        (!self.config.url_opener.is_empty() && !self.mouse_reported(state))
            .then(|| self.cell_at(x, y))
    }

    fn motion(&mut self, x: i32, y: i32, state: u32, time: xlib::Time) {
        // Dragged off the URL: it's a selection now.
        if self
            .url_click
            .as_ref()
            .is_some_and(|(at, _)| *at != self.cell_at(x, y))
        {
            self.url_click = None;
        }
        if self.mouse_reported(state) {
            let at = self.cell_at(x, y);
            if let Some(report) =
                self.mouse
                    .report(MouseEvent::Motion, at, state, self.term.win_mode())
            {
                self.send(&report, false);
            }
            return;
        }
        self.select(x, y, state, time, false);
    }

    /// Drags the selection to `(x, y)`; `done` on release, which offers it
    /// as PRIMARY. CLIPBOARD only gets it from `clipboard_copy`. st's
    /// `mousesel`.
    fn select(&mut self, x: i32, y: i32, state: u32, time: xlib::Time, done: bool) {
        let state = state & !self.config.force_mouse_mod.0 & !crate::bindings::IGNORED;
        let kind = if state == self.config.rect_select_mod.0 {
            SelectionKind::Rectangular
        } else {
            SelectionKind::Regular
        };
        let (col, row) = self.cell_at(x, y);
        self.term.selection_extend(col, row, kind, done);
        if done
            && let Some(text) = self.term.selection_text()
            && !self.x.set_primary(text, time)
        {
            self.term.selection_clear();
        }
    }

    fn paste(&mut self, p: Paste) {
        self.term.scroll_view(i64::MIN);
        let bracketed = self.term.win_mode().contains(WinMode::BRACKETED_PASTE);
        if bracketed && p.first {
            self.send(b"\x1b[200~", false);
        }
        self.send(&p.data, true);
        if bracketed && p.last {
            self.send(b"\x1b[201~", false);
        }
    }

    /// Draws what changed, and the cursor. st's `draw`.
    fn draw(&mut self) {
        // Even unseen, so the server lets go of them.
        let freed = self.term.take_freed_images();
        self.x.pictures.free(&freed);
        if !self.visible {
            return;
        }
        // Found again each time: output and scrolling move URLs about.
        let url = self.url_pointer();
        self.term.hover_url(url);
        let pointer = if self.term.url_hovering() {
            Pointer::Url
        } else if self
            .pointer
            .is_some_and(|(_, _, state)| self.mouse_reported(state))
        {
            Pointer::App
        } else {
            Pointer::Text
        };
        self.x.set_pointer(pointer);
        let term = &mut self.term;
        let mode = term.win_mode();
        let frame = Frame {
            reverse: mode.contains(WinMode::REVERSE),
            blink_hidden: self.blink_hidden,
            focused: self.focused,
            // Scrolled back, the cursor's line may not be in view.
            cursor_hidden: mode.contains(WinMode::HIDE_CURSOR) || term.scrolled(),
            cursor_shape: term.cursor_shape(),
            cursor_thickness: self.config.cursor_thickness,
            default_attr: self.config.default_attr.into(),
        };
        // Move what's drawn as the rows moved, the old cursor with it.
        let (_, mut oy) = self.old_cursor;
        for s in term.take_scrolls() {
            self.x.scroll(s, term.cols());
            oy = s.follow(oy);
        }
        // Where the cursor was may be off the screen since. Its whole row
        // is drawn over it, as glyphs may reach across cells.
        let oy = oy.min(term.rows() - 1);
        for y in 0..term.rows() {
            if term.take_dirty(y) || y == oy {
                self.x.draw_row(term, y, &frame);
            }
        }
        let cursor = term.cursor();
        self.x.draw_cursor(term, cursor, &frame);
        self.x.present();
        if cursor != self.old_cursor {
            self.x.set_ime_spot(cursor.0, cursor.1);
        }
        self.old_cursor = cursor;
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn pollfd(fd: i32, events: c_short) -> libc::pollfd {
    libc::pollfd {
        fd,
        events,
        revents: 0,
    }
}

/// `poll`, with sub-millisecond timeouts; `None` waits for ever.
fn poll(fds: &mut [libc::pollfd], timeout: Option<Duration>) -> io::Result<()> {
    let ts = timeout.map(|t| libc::timespec {
        tv_sec: t.as_secs() as libc::time_t,
        tv_nsec: t.subsec_nanos().into(),
    });
    let tsp = ts.as_ref().map_or(std::ptr::null(), |t| t as *const _);
    // SAFETY: `fds` is valid for its length; `tsp` is null or points at a
    // timespec that outlives the call.
    let rc = unsafe {
        libc::ppoll(
            fds.as_mut_ptr(),
            fds.len() as libc::nfds_t,
            tsp,
            std::ptr::null(),
        )
    };
    match rc {
        -1 if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => Ok(()),
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// `file://<this machine>/path` as `file:///path`. cargo writes its file
/// links with the host name, which plain `xdg-open`, outside a desktop,
/// takes for part of the path. Other hosts' files are left alone.
fn local_file_uri<'a>(uri: &'a str, host: &str) -> Cow<'a, str> {
    if let Some(rest) = uri.strip_prefix("file://")
        && let Some((h, path)) = rest.split_once('/')
        && !h.is_empty()
        && (h.eq_ignore_ascii_case(host) || h.eq_ignore_ascii_case("localhost"))
    {
        return format!("file:///{path}").into();
    }
    uri.into()
}

/// This machine's name; empty if it can't be had.
fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most `buf.len()` bytes into `buf`.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return String::new();
    }
    CStr::from_bytes_until_nul(&buf)
        .map(|h| h.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_file_uris_lose_the_host() {
        let local = |uri| local_file_uri(uri, "box.example");
        assert_eq!(local("file://box.example/tmp/a b"), "file:///tmp/a b");
        assert_eq!(local("file://localhost/tmp/a"), "file:///tmp/a");
        assert_eq!(local("file:///tmp/a"), "file:///tmp/a");
        assert_eq!(local("file://elsewhere/tmp/a"), "file://elsewhere/tmp/a");
        assert_eq!(local("https://box.example/a"), "https://box.example/a");
    }
}
