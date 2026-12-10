//! rsterm end to end, in a private Xvfb: what the program prints is drawn,
//! keys and pastes reach it, and the window follows along. Skipped when
//! Xvfb isn't installed.

use std::ffi::{CStr, CString, c_int, c_ulong};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use std::{fs, ptr, thread};

use x11::xlib;

/// One X server at a time: they're cheap, but the tests are timing-bound.
static SERIAL: Mutex<()> = Mutex::new(());

struct Xvfb {
    child: Child,
    display: String,
    _serial: MutexGuard<'static, ()>,
}

impl Xvfb {
    fn start() -> Option<Xvfb> {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let spawned = Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-nolisten",
                "tcp",
                // Keep root properties (`xrdb`) when the last client leaves.
                "-noreset",
                "-screen",
                "0",
                "800x600x24",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("Xvfb not installed, skipping");
                return None;
            }
            Err(e) => panic!("can't start Xvfb: {e}"),
        };
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(!line.trim().is_empty(), "Xvfb didn't report a display");
        Some(Xvfb {
            child,
            display: format!(":{}", line.trim()),
            _serial: serial,
        })
    }
}

impl Drop for Xvfb {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A scratch directory: the config, and files the program leaves.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("rsterm-x-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("rsterm")).unwrap();
        Dir(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Waits for `name` to hold `want`.
    fn wait_for(&self, name: &str, want: &[u8]) {
        let path = self.path(name);
        let got = wait(|| fs::read(&path).ok().filter(|got| got == want));
        assert!(
            got.is_some(),
            "{name}: want {want:?}, got {:?}",
            fs::read(&path).ok()
        );
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Polls `f` for up to 10 s.
fn wait<T>(mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Some(v) = f() {
            return Some(v);
        }
        thread::sleep(Duration::from_millis(20));
    }
    None
}

/// The rsterm under test, killed on drop if it's still running.
struct Rsterm {
    child: Child,
    dir: Dir,
    dpy: *mut xlib::Display,
    win: xlib::Window,
    _x: Xvfb,
}

impl Rsterm {
    /// Starts rsterm with `args` and `script` as its program, under a
    /// config of `config`, where `$DIR` is the scratch directory. The script starts once the window is up and its
    /// id is known.
    fn start(name: &str, config: &str, args: &[&str], script: &str) -> Option<Rsterm> {
        Some(Rsterm::start_on(Xvfb::start()?, name, config, args, script))
    }

    /// `start` on a server the caller has set up.
    fn start_on(x: Xvfb, name: &str, config: &str, args: &[&str], script: &str) -> Rsterm {
        let dir = Dir::new(name);
        let config = config.replace("$DIR", &dir.0.to_string_lossy());
        fs::write(dir.path("rsterm/rsterm.toml"), config).unwrap();
        let script = format!(
            "cd '{}' && echo $WINDOWID > winid && {script}",
            dir.0.display()
        );
        let child = Command::new(env!("CARGO_BIN_EXE_rsterm"))
            .args(args)
            .args(["-e", "/bin/sh", "-c", &script])
            .env("DISPLAY", &x.display)
            .env("XDG_CONFIG_HOME", &dir.0)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let display = CString::new(x.display.clone()).unwrap();
        // SAFETY: a valid display name; closed in drop.
        let dpy = unsafe { xlib::XOpenDisplay(display.as_ptr()) };
        assert!(!dpy.is_null());
        let winid = dir.path("winid");
        let win =
            wait(|| fs::read_to_string(&winid).ok()?.trim().parse().ok()).expect("no WINDOWID");
        Rsterm {
            child,
            dir,
            dpy,
            win,
            _x: x,
        }
    }

    fn property(&self, name: &CStr) -> Option<Vec<u8>> {
        // SAFETY: plain property read; the data is copied and freed.
        unsafe {
            let atom = xlib::XInternAtom(self.dpy, name.as_ptr(), xlib::False);
            let (mut kind, mut format, mut n, mut rest) = (0, 0, 0, 0);
            let mut data = ptr::null_mut();
            xlib::XGetWindowProperty(
                self.dpy,
                self.win,
                atom,
                0,
                1024,
                xlib::False,
                xlib::AnyPropertyType as c_ulong,
                &mut kind,
                &mut format,
                &mut n,
                &mut rest,
                &mut data,
            );
            if data.is_null() {
                return None;
            }
            let bytes = n as usize
                * if format == 32 {
                    size_of::<std::ffi::c_long>()
                } else {
                    format as usize / 8
                };
            let out = std::slice::from_raw_parts(data, bytes).to_vec();
            xlib::XFree(data.cast());
            Some(out)
        }
    }

    fn wait_property(&self, name: &CStr, want: &[u8]) {
        let got = wait(|| self.property(name).filter(|got| got == want));
        assert!(
            got.is_some(),
            "{name:?}: want {want:?}, got {:?}",
            self.property(name)
        );
    }

    /// The window's pixel at `(x, y)` as 0xRRGGBB.
    fn pixel(&self, x: c_int, y: c_int) -> c_ulong {
        self.raw_pixel(x, y) & 0xffffff
    }

    /// The window's pixel at `(x, y)` as is: 0xAARRGGBB on a 32-bit visual.
    fn raw_pixel(&self, x: c_int, y: c_int) -> c_ulong {
        // SAFETY: a 1×1 image of our test window, destroyed after reading.
        unsafe {
            let img = xlib::XGetImage(self.dpy, self.win, x, y, 1, 1, !0, xlib::ZPixmap);
            assert!(!img.is_null(), "XGetImage failed");
            let p = xlib::XGetPixel(img, 0, 0);
            xlib::XDestroyImage(img);
            p
        }
    }

    fn attributes(&self) -> xlib::XWindowAttributes {
        // SAFETY: plain query on the test window.
        unsafe {
            let mut attrs: xlib::XWindowAttributes = std::mem::zeroed();
            xlib::XGetWindowAttributes(self.dpy, self.win, &mut attrs);
            attrs
        }
    }

    fn wait_pixel(&self, x: c_int, y: c_int, want: c_ulong) {
        let got = wait(|| Some(self.pixel(x, y)).filter(|&p| p == want));
        assert!(
            got.is_some(),
            "pixel ({x}, {y}): want {want:06x}, got {:06x}",
            self.pixel(x, y)
        );
    }

    /// Presses and releases the key `sym` with modifiers `state`, as
    /// synthetic events.
    fn key(&self, sym: u32, state: u32) {
        // SAFETY: plain event sending to the test window.
        unsafe {
            let code = xlib::XKeysymToKeycode(self.dpy, sym.into());
            assert_ne!(code, 0, "no keycode for keysym {sym:#x}");
            for kind in [xlib::KeyPress, xlib::KeyRelease] {
                let mut ev: xlib::XEvent = std::mem::zeroed();
                ev.key = xlib::XKeyEvent {
                    type_: kind,
                    serial: 0,
                    send_event: xlib::True,
                    display: self.dpy,
                    window: self.win,
                    root: xlib::XDefaultRootWindow(self.dpy),
                    subwindow: 0,
                    time: xlib::CurrentTime,
                    x: 1,
                    y: 1,
                    x_root: 1,
                    y_root: 1,
                    state,
                    keycode: code.into(),
                    same_screen: xlib::True,
                };
                xlib::XSendEvent(self.dpy, self.win, xlib::True, xlib::KeyPressMask, &mut ev);
            }
            xlib::XFlush(self.dpy);
        }
    }

    /// Presses and releases mouse `button` with modifiers `state`, as
    /// synthetic events, over the first cell.
    fn button(&self, button: u32, state: u32) {
        self.send_button(xlib::ButtonPress, button, (4, 4), state);
        self.send_button(xlib::ButtonRelease, button, (4, 4), state);
    }

    /// A synthetic press or release (`kind`) of `button` at `(x, y)`.
    fn send_button(&self, kind: c_int, button: u32, (x, y): (c_int, c_int), state: u32) {
        // SAFETY: plain event sending to the test window.
        unsafe {
            let mut ev: xlib::XEvent = std::mem::zeroed();
            ev.button = xlib::XButtonEvent {
                type_: kind,
                serial: 0,
                send_event: xlib::True,
                display: self.dpy,
                window: self.win,
                root: xlib::XDefaultRootWindow(self.dpy),
                subwindow: 0,
                time: xlib::CurrentTime,
                x,
                y,
                x_root: x,
                y_root: y,
                state,
                button,
                same_screen: xlib::True,
            };
            xlib::XSendEvent(self.dpy, self.win, xlib::True, 0, &mut ev);
            xlib::XFlush(self.dpy);
        }
    }

    /// A synthetic pointer move to `(x, y)`.
    fn send_motion(&self, (x, y): (c_int, c_int), state: u32) {
        // SAFETY: plain event sending to the test window.
        unsafe {
            let mut ev: xlib::XEvent = std::mem::zeroed();
            ev.motion = xlib::XMotionEvent {
                type_: xlib::MotionNotify,
                serial: 0,
                send_event: xlib::True,
                display: self.dpy,
                window: self.win,
                root: xlib::XDefaultRootWindow(self.dpy),
                subwindow: 0,
                time: xlib::CurrentTime,
                x,
                y,
                x_root: x,
                y_root: y,
                state,
                is_hint: 0,
                same_screen: xlib::True,
            };
            xlib::XSendEvent(self.dpy, self.win, xlib::True, 0, &mut ev);
            xlib::XFlush(self.dpy);
        }
    }

    /// The window's pixels in a `w` × `h` rectangle at `(x, y)`.
    fn pixels(&self, x: c_int, y: c_int, w: c_int, h: c_int) -> Vec<c_ulong> {
        (y..y + h)
            .flat_map(|py| (x..x + w).map(move |px| (px, py)))
            .map(|(px, py)| self.pixel(px, py))
            .collect()
    }

    /// The window's pixels in a `w` × `h` rectangle at `(x, y)` as they
    /// are, row by row, in one request.
    fn raw_pixels(&self, x: c_int, y: c_int, w: c_int, h: c_int) -> Vec<c_ulong> {
        // SAFETY: an image of our test window, destroyed after reading.
        unsafe {
            let img = xlib::XGetImage(
                self.dpy,
                self.win,
                x,
                y,
                w as u32,
                h as u32,
                !0,
                xlib::ZPixmap,
            );
            assert!(!img.is_null(), "XGetImage failed");
            let px = (0..h)
                .flat_map(|py| (0..w).map(move |px| (px, py)))
                .map(|(px, py)| xlib::XGetPixel(img, px, py))
                .collect();
            xlib::XDestroyImage(img);
            px
        }
    }

    /// Waits for rsterm to exit; its status and what it said.
    fn exit(mut self) -> (ExitStatus, String) {
        let status = wait(|| self.child.try_wait().unwrap()).expect("rsterm didn't exit");
        let mut err = String::new();
        std::io::Read::read_to_string(self.child.stderr.as_mut().unwrap(), &mut err).unwrap();
        (status, err)
    }
}

impl Drop for Rsterm {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // SAFETY: opened in `start`.
        unsafe { xlib::XCloseDisplay(self.dpy) };
    }
}

/// A font every fontconfig setup has, at a known size.
const CONFIG: &str = "font = \"monospace:pixelsize=12\"\nborder_px = 2\n";

/// Nothing is bound by default; these are what the tests press.
const BINDINGS: &str = r#"
[shortcuts]
"Shift+Insert" = "selection_paste"
"Alt+c" = "clipboard_copy"
"Shift+Home" = "scroll_to_top"
"Ctrl+Shift+Prior" = "zoom_in"

[mouse]
"Button4" = { scroll_up = 3 }
"Shift+Button4" = "scroll_page_up"
"Button5" = { scroll_down = 3 }
"Shift+Button5" = "scroll_page_down"
"#;

#[test]
fn draws_output_and_titles_the_window() {
    let Some(t) = Rsterm::start(
        "draw",
        CONFIG,
        &["-t", "start title", "-c", "MyClass"],
        "printf '\\033[41m    \\033[0m\\033[1;44H\\033[48;2;1;2;3m \\033[0m'; sleep 30",
    ) else {
        return;
    };
    t.wait_property(c"_NET_WM_NAME", b"start title");
    // Instance from term_name, class from -c.
    t.wait_property(c"WM_CLASS", b"st-256color\0MyClass\0");
    let pid = t.property(c"_NET_WM_PID").unwrap();
    assert_eq!(
        u32::from_ne_bytes(pid[..4].try_into().unwrap()),
        t.child.id()
    );

    // Red background behind the first cells, truecolor further on; the
    // border and the rest are the default background.
    t.wait_pixel(4, 4, 0xcd0000);
    let cw = {
        // Cell 44 starts at border + 43 cell widths; find it by its color.
        let x = wait(|| (2..800).find(|&x| t.pixel(x, 4) == 0x010203)).expect("no truecolor cell");
        (x - 2) / 43
    };
    assert!(cw > 3, "cell width {cw}");
    assert_eq!(t.pixel(0, 0), 0);
    assert_eq!(t.pixel(2 + 4 * cw + 1, 4), 0);
}

#[test]
fn programs_set_the_title_and_keys_reach_them() {
    let Some(t) = Rsterm::start(
        "keys",
        CONFIG,
        &[],
        "printf '\\033]2;from the program\\007'; stty raw -echo; head -c 13 > got; sleep 30",
    ) else {
        return;
    };
    t.wait_property(c"_NET_WM_NAME", b"from the program");
    t.wait_property(c"WM_NAME", b"from the program");
    use x11::keysym::*;
    t.key(XK_a, 0);
    // Shift is applied by the keymap.
    t.key(XK_b, xlib::ShiftMask);
    // From the key table.
    t.key(XK_Up, 0);
    t.key(XK_Up, xlib::ControlMask);
    // Alt and an unbound key: ESC and the key.
    t.key(XK_x, xlib::Mod1Mask);
    t.dir.wait_for("got", b"aB\x1b[A\x1b[1;5A\x1bx");
}

#[test]
fn pastes_primary_bracketed() {
    let Some(t) = Rsterm::start(
        "paste",
        &format!("{CONFIG}{BINDINGS}"),
        &[],
        "printf '\\033[?2004h'; stty raw -echo; head -c 21 > got; sleep 30",
    ) else {
        return;
    };
    // SAFETY: a window of our own that owns PRIMARY and answers for it.
    unsafe {
        let dpy = t.dpy;
        let root = xlib::XDefaultRootWindow(dpy);
        let owner = xlib::XCreateSimpleWindow(dpy, root, 0, 0, 1, 1, 0, 0, 0);
        xlib::XSetSelectionOwner(dpy, xlib::XA_PRIMARY, owner, xlib::CurrentTime);
        assert_eq!(xlib::XGetSelectionOwner(dpy, xlib::XA_PRIMARY), owner);
        // Give the shell a moment to turn bracketed paste on.
        thread::sleep(Duration::from_millis(300));
        t.key(x11::keysym::XK_Insert, xlib::ShiftMask);
        let text = b"two\nlines";
        let answered = wait(|| {
            while xlib::XPending(dpy) > 0 {
                let mut ev: xlib::XEvent = std::mem::zeroed();
                xlib::XNextEvent(dpy, &mut ev);
                if ev.get_type() != xlib::SelectionRequest {
                    continue;
                }
                let req = ev.selection_request;
                xlib::XChangeProperty(
                    dpy,
                    req.requestor,
                    req.property,
                    req.target,
                    8,
                    xlib::PropModeReplace,
                    text.as_ptr(),
                    text.len() as c_int,
                );
                let mut reply: xlib::XEvent = std::mem::zeroed();
                reply.selection = xlib::XSelectionEvent {
                    type_: xlib::SelectionNotify,
                    serial: 0,
                    send_event: xlib::True,
                    display: dpy,
                    requestor: req.requestor,
                    selection: req.selection,
                    target: req.target,
                    property: req.property,
                    time: req.time,
                };
                xlib::XSendEvent(dpy, req.requestor, xlib::False, 0, &mut reply);
                xlib::XFlush(dpy);
                return Some(());
            }
            None
        });
        assert!(answered.is_some(), "rsterm never asked for PRIMARY");
    }
    t.dir.wait_for("got", b"\x1b[200~two\rlines\x1b[201~");
}

#[test]
fn pastes_incr_bracketed() {
    let Some(t) = Rsterm::start(
        "paste-incr",
        &format!("{CONFIG}{BINDINGS}"),
        &[],
        "printf '\\033[?2004h'; stty raw -echo; head -c 21 > got; sleep 30",
    ) else {
        return;
    };
    // SAFETY: a window of our own that owns PRIMARY and sends it via INCR.
    unsafe {
        let dpy = t.dpy;
        let root = xlib::XDefaultRootWindow(dpy);
        let owner = xlib::XCreateSimpleWindow(dpy, root, 0, 0, 1, 1, 0, 0, 0);
        let incr = xlib::XInternAtom(dpy, c"INCR".as_ptr(), xlib::False);
        xlib::XSetSelectionOwner(dpy, xlib::XA_PRIMARY, owner, xlib::CurrentTime);
        assert_eq!(xlib::XGetSelectionOwner(dpy, xlib::XA_PRIMARY), owner);
        thread::sleep(Duration::from_millis(300));
        t.key(x11::keysym::XK_Insert, xlib::ShiftMask);

        let req = wait(|| {
            while xlib::XPending(dpy) > 0 {
                let mut ev: xlib::XEvent = std::mem::zeroed();
                xlib::XNextEvent(dpy, &mut ev);
                if ev.get_type() == xlib::SelectionRequest {
                    return Some(ev.selection_request);
                }
            }
            None
        })
        .expect("rsterm never asked for PRIMARY");

        xlib::XSelectInput(dpy, req.requestor, xlib::PropertyChangeMask);
        let size: std::ffi::c_long = 9;
        xlib::XChangeProperty(
            dpy,
            req.requestor,
            req.property,
            incr,
            32,
            xlib::PropModeReplace,
            (&raw const size).cast(),
            1,
        );
        let mut reply: xlib::XEvent = std::mem::zeroed();
        reply.selection = xlib::XSelectionEvent {
            type_: xlib::SelectionNotify,
            serial: 0,
            send_event: xlib::True,
            display: dpy,
            requestor: req.requestor,
            selection: req.selection,
            target: req.target,
            property: req.property,
            time: req.time,
        };
        xlib::XSendEvent(dpy, req.requestor, xlib::False, 0, &mut reply);
        xlib::XFlush(dpy);

        for chunk in [&b"two\n"[..], &b"lines"[..], &b""[..]] {
            let deleted = wait(|| {
                while xlib::XPending(dpy) > 0 {
                    let mut ev: xlib::XEvent = std::mem::zeroed();
                    xlib::XNextEvent(dpy, &mut ev);
                    if ev.get_type() == xlib::PropertyNotify
                        && ev.property.window == req.requestor
                        && ev.property.atom == req.property
                        && ev.property.state == xlib::PropertyDelete
                    {
                        return Some(());
                    }
                }
                None
            });
            assert!(deleted.is_some(), "rsterm never deleted INCR property");
            xlib::XChangeProperty(
                dpy,
                req.requestor,
                req.property,
                req.target,
                8,
                xlib::PropModeReplace,
                chunk.as_ptr(),
                chunk.len() as c_int,
            );
            xlib::XFlush(dpy);
        }
    }
    t.dir.wait_for("got", b"\x1b[200~two\rlines\x1b[201~");
}

#[test]
fn resizing_the_window_resizes_the_tty() {
    let Some(t) = Rsterm::start(
        "resize",
        CONFIG,
        &["-g", "40x10"],
        "stty size > before; trap 'stty size > after' WINCH; while :; do sleep 0.05; done",
    ) else {
        return;
    };
    t.dir.wait_for("before", b"10 40\n");
    // Twice the size: cells are whole, so the grid doubles too.
    let mut attrs: xlib::XWindowAttributes = unsafe { std::mem::zeroed() };
    // SAFETY: plain calls on the test window.
    unsafe {
        xlib::XGetWindowAttributes(t.dpy, t.win, &mut attrs);
        let (w, h) = (attrs.width - 4, attrs.height - 4);
        xlib::XResizeWindow(t.dpy, t.win, (2 * w + 4) as u32, (2 * h + 4) as u32);
        xlib::XFlush(t.dpy);
    }
    t.dir.wait_for("after", b"20 80\n");
}

#[test]
fn the_grid_stays_top_left_in_any_window_size() {
    let Some(t) = Rsterm::start(
        "anysize",
        CONFIG,
        &["-g", "10x2"],
        // A green cell once the resize reaches the shell, so the test
        // knows rsterm has redrawn at the new size.
        "trap 'printf \"\\033[42m \\033[0m\"' WINCH; \
         printf '\\033[41m \\033[0m'; while :; do sleep 30 & wait; done",
    ) else {
        return;
    };
    const RED: c_ulong = 0xcd0000;
    const GREEN: c_ulong = 0x00cd00;
    // The top left of the `color` cell, from the window's top left 40 × 20.
    let cell_from = |t: &Rsterm, color: c_ulong| {
        let px: Vec<(c_int, c_int)> = (0..20)
            .flat_map(|y| (0..40).map(move |x| (x, y)))
            .filter(|&(x, y)| t.pixel(x, y) == color)
            .collect();
        Some((px.iter().map(|p| p.0).min()?, px.iter().map(|p| p.1).min()?))
    };
    assert_eq!(wait(|| cell_from(&t, RED)), Some((2, 2)));

    // No resize increments, so the window manager can size it freely.
    // SAFETY: the hints are written into `hints`.
    unsafe {
        let mut hints: xlib::XSizeHints = std::mem::zeroed();
        let mut supplied = 0;
        assert_ne!(
            xlib::XGetWMNormalHints(t.dpy, t.win, &mut hints, &mut supplied),
            0
        );
        assert_eq!(hints.flags & xlib::PResizeInc, 0);
        assert_ne!(hints.flags & xlib::PMinSize, 0);
    }

    // A column and 4 pixels wider, 6 pixels taller: the grid stays put and
    // the spare goes right and bottom.
    let attrs = t.attributes();
    let cw = (attrs.width - 4) / 10;
    let (w, h) = (attrs.width + cw + 4, attrs.height + 6);
    // SAFETY: plain call on the test window.
    unsafe {
        xlib::XResizeWindow(t.dpy, t.win, w as u32, h as u32);
        xlib::XFlush(t.dpy);
    }
    // Polled until it's in place: a read can land mid-draw.
    assert_eq!(
        wait(|| cell_from(&t, GREEN).filter(|&p| p == (2 + cw, 2))),
        Some((2 + cw, 2)),
        "green starts at {:?}",
        cell_from(&t, GREEN)
    );
    assert_eq!(cell_from(&t, RED), Some((2, 2)));
    // The pixels past the last cell are the background.
    assert_eq!(t.pixel(w - 1, h - 1), 0);
    assert_eq!(t.pixel(1, 1), 0);
}

#[test]
fn alpha_makes_only_the_default_background_see_through() {
    let Some(t) = Rsterm::start(
        "alpha",
        &format!("{CONFIG}[colors]\nbackground = \"#ff0000\"\n"),
        &["-A", "0.5"],
        "printf '\\033[44m \\033[0m'; read x; printf '\\033]11;#00ff00\\007'; sleep 30",
    ) else {
        return;
    };
    assert_eq!(t.attributes().depth, 32);
    // Each channel of `p` within rounding of `want`'s: servers differ.
    let near = |p: c_ulong, want: c_ulong| {
        (0..4).all(|i| ((p >> (8 * i)) & 0xff).abs_diff((want >> (8 * i)) & 0xff) <= 1)
    };
    let wait_raw = |x, y, want| {
        let got = wait(|| Some(t.raw_pixel(x, y)).filter(|&p| near(p, want)));
        assert!(
            got.is_some(),
            "({x}, {y}): want {want:08x}, got {:08x}",
            t.raw_pixel(x, y)
        );
    };
    // Premultiplied red, half opaque, in the border; the blue cell is
    // opaque.
    wait_raw(0, 0, 0x8080_0000);
    wait_raw(3, 3, 0xff00_00ee);
    // A program setting the background keeps the alpha.
    t.key(x11::keysym::XK_Return, 0);
    wait_raw(0, 0, 0x8000_8000);
}

/// What `xrdb -load` does: sets the root window's `RESOURCE_MANAGER`.
fn xrdb(x: &Xvfb, resources: &str) {
    let display = CString::new(x.display.clone()).unwrap();
    // SAFETY: a valid display name; the property data outlives the call,
    // and the connection is closed after a sync.
    unsafe {
        let dpy = xlib::XOpenDisplay(display.as_ptr());
        assert!(!dpy.is_null());
        xlib::XChangeProperty(
            dpy,
            xlib::XDefaultRootWindow(dpy),
            xlib::XA_RESOURCE_MANAGER,
            xlib::XA_STRING,
            8,
            xlib::PropModeReplace,
            resources.as_ptr(),
            resources.len() as c_int,
        );
        xlib::XSync(dpy, xlib::False);
        xlib::XCloseDisplay(dpy);
    }
}

#[test]
fn colors_come_from_x_resources_over_the_config() {
    let Some(x) = Xvfb::start() else {
        return;
    };
    xrdb(
        &x,
        "rsterm.background:\t#102030 \n*color1: #0000ff\nst.color2: #ffffff\n",
    );
    let t = Rsterm::start_on(
        x,
        "xresources",
        &format!(
            "{CONFIG}[colors]\nbackground = \"#ff0000\"\n\
             normal = [\"black\", \"#ff0000\", \"#00ff00\", \"yellow3\", \
             \"blue2\", \"magenta3\", \"cyan3\", \"gray90\"]\n"
        ),
        &[],
        "printf '\\033[41m \\033[42m \\033[0m'; sleep 30",
    );
    // No window manager, so the window is exactly 80 cells and the border.
    let cw = (t.attributes().width - 4) / 80;
    // The resource beats the config, trailing blank and all.
    t.wait_pixel(0, 0, 0x102030);
    // `*color1` matches rsterm too.
    t.wait_pixel(3, 3, 0x0000ff);
    // `st.` resources are st's, not ours.
    t.wait_pixel(cw + 3, 3, 0x00ff00);
}

/// `$DIR/opener`, a `url_opener` that adds its argument to `$DIR/opened`.
fn write_opener(t: &Rsterm) {
    let opener = t.dir.path("opener");
    fs::write(
        &opener,
        "#!/bin/sh\nprintf '%s\\n' \"$1\" >> \"$(dirname \"$0\")/opened\"\n",
    )
    .unwrap();
    fs::set_permissions(&opener, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

#[test]
fn urls_underline_under_the_pointer_and_open_on_click() {
    let Some(t) = Rsterm::start(
        "url",
        &format!("{CONFIG}url_opener = \"$DIR/opener\"\n"),
        &["-g", "40x10"],
        "printf 'go https://a.example/x ok'; sleep 30",
    ) else {
        return;
    };
    write_opener(&t);

    let attrs = t.attributes();
    let (cw, ch) = ((attrs.width - 4) / 40, (attrs.height - 4) / 10);
    let at = |col: c_int| (2 + col * cw + cw / 2, 2 + ch / 2);
    // The URL's cells, 3 to 21.
    let url_cells = || t.pixels(2 + 3 * cw, 2, 19 * cw, ch);
    wait(|| url_cells().iter().any(|&p| p != 0).then_some(())).expect("nothing drawn");
    let plain = url_cells();

    t.send_motion(at(5), 0);
    wait(|| (url_cells() != plain).then_some(())).expect("URL not underlined");
    t.send_motion(at(30), 0);
    wait(|| (url_cells() == plain).then_some(())).expect("underline stayed");

    t.send_button(xlib::ButtonPress, 1, at(5), 0);
    t.send_button(xlib::ButtonRelease, 1, at(5), xlib::Button1Mask);
    t.dir.wait_for("opened", b"https://a.example/x\n");

    // A drag from the URL selects instead.
    t.send_button(xlib::ButtonPress, 1, at(5), 0);
    t.send_motion(at(10), xlib::Button1Mask);
    t.send_button(xlib::ButtonRelease, 1, at(10), xlib::Button1Mask);
    // SAFETY: a plain query.
    wait(|| (unsafe { xlib::XGetSelectionOwner(t.dpy, xlib::XA_PRIMARY) } == t.win).then_some(()))
        .expect("the drag didn't select");
    thread::sleep(Duration::from_millis(300));
    assert_eq!(
        fs::read(t.dir.path("opened")).unwrap(),
        b"https://a.example/x\n"
    );
}

#[test]
fn hyperlinks_change_the_pointer_and_open_their_uri() {
    let Some(t) = Rsterm::start(
        "hyperlink",
        &format!("{CONFIG}url_opener = \"$DIR/opener\"\n"),
        &["-g", "40x10"],
        "printf 'go \\033]8;;file://%s/tmp/a\\033\\\\linked\\033]8;;\\033\\\\ ok' \"$(uname -n)\"; \
         sleep 30",
    ) else {
        return;
    };
    write_opener(&t);

    let attrs = t.attributes();
    let (cw, ch) = ((attrs.width - 4) / 40, (attrs.height - 4) / 10);
    let at = |col: c_int| (2 + col * cw + cw / 2, 2 + ch / 2);
    // The link's cells, 3 to 8.
    let link_cells = || t.pixels(2 + 3 * cw, 2, 6 * cw, ch);
    wait(|| link_cells().iter().any(|&p| p != 0).then_some(())).expect("nothing drawn");
    let plain = link_cells();

    // The real pointer, warped over the window, for its shape.
    let pointer_over = |(x, y): (c_int, c_int)| {
        // SAFETY: plain requests on the test's display; the image is
        // freed once read.
        unsafe {
            xlib::XWarpPointer(t.dpy, 0, t.win, 0, 0, 0, 0, x, y);
            xlib::XSync(t.dpy, xlib::False);
        }
    };
    // SAFETY: as above.
    let pointer_shape = || unsafe {
        let image = x11::xfixes::XFixesGetCursorImage(t.dpy);
        assert!(!image.is_null(), "no cursor image");
        let serial = (*image).cursor_serial;
        xlib::XFree(image.cast());
        serial
    };
    pointer_over(at(20));
    thread::sleep(Duration::from_millis(200));
    let text_pointer = pointer_shape();
    pointer_over(at(5));
    wait(|| (link_cells() != plain).then_some(())).expect("link not underlined");
    wait(|| (pointer_shape() != text_pointer).then_some(())).expect("pointer didn't change");
    pointer_over(at(20));
    wait(|| (link_cells() == plain).then_some(())).expect("underline stayed");
    wait(|| (pointer_shape() == text_pointer).then_some(())).expect("pointer didn't change back");

    // The host is this machine, so it's left off for plain xdg-open.
    t.send_button(xlib::ButtonPress, 1, at(5), 0);
    t.send_button(xlib::ButtonRelease, 1, at(5), xlib::Button1Mask);
    t.dir.wait_for("opened", b"file:///tmp/a\n");
}

#[test]
fn exit_status_and_closing() {
    let Some(t) = Rsterm::start("exit", CONFIG, &[], "exit 3") else {
        return;
    };
    let (status, err) = t.exit();
    assert_eq!(status.code(), Some(1));
    assert!(err.contains("child exited with status 3"), "{err}");

    let Some(t) = Rsterm::start("close", CONFIG, &[], "sleep 30") else {
        return;
    };
    // What a window manager sends when the window is closed.
    // SAFETY: plain calls on the test window.
    unsafe {
        let mut ev: xlib::XEvent = std::mem::zeroed();
        let protocols = xlib::XInternAtom(t.dpy, c"WM_PROTOCOLS".as_ptr(), xlib::False);
        let delete = xlib::XInternAtom(t.dpy, c"WM_DELETE_WINDOW".as_ptr(), xlib::False);
        ev.client_message.type_ = xlib::ClientMessage;
        ev.client_message.window = t.win;
        ev.client_message.message_type = protocols;
        ev.client_message.format = 32;
        ev.client_message.data.as_longs_mut()[0] = delete as std::ffi::c_long;
        xlib::XSendEvent(t.dpy, t.win, xlib::False, 0, &mut ev);
        xlib::XFlush(t.dpy);
    }
    let (status, err) = t.exit();
    assert!(status.success(), "{status}: {err}");
}

/// #30: a COLRv1 font as the font had Xft send glyphs the server
/// rejects, and the X error killed rsterm. It's refused instead.
#[test]
fn color_fonts_with_outlines_are_refused() {
    let Some(x) = Xvfb::start() else {
        return;
    };
    let dir = Dir::new("colr");
    let fonts = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data");
    let conf = format!(
        "<?xml version=\"1.0\"?>\n<!DOCTYPE fontconfig SYSTEM \"fonts.dtd\">\n<fontconfig>\
         <include>/etc/fonts/fonts.conf</include><dir>{fonts}</dir>\
         <cachedir>{}</cachedir></fontconfig>\n",
        dir.path("fc-cache").display()
    );
    fs::write(dir.path("fonts.conf"), conf).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_rsterm"))
        .args(["-f", "rsterm COLRv1 test:pixelsize=12", "-e", "/bin/true"])
        .env("DISPLAY", &x.display)
        .env("XDG_CONFIG_HOME", &dir.0)
        .env("FONTCONFIG_FILE", dir.path("fonts.conf"))
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(err.contains("can't open font"), "{err}");
}

#[test]
fn mouse_selection_becomes_primary_and_alt_c_copies_it() {
    let Some(t) = Rsterm::start(
        "select",
        &format!("{CONFIG}{BINDINGS}"),
        &["-g", "40x10"],
        "printf 'hello world'; sleep 30",
    ) else {
        return;
    };
    let attrs = t.attributes();
    let cw = (attrs.width - 4) / 40;
    let ch = (attrs.height - 4) / 10;
    let at = |col: c_int| (2 + col * cw + cw / 2, 2 + ch / 2);
    // Wait for the text to be on screen: the first cell's not blank.
    wait(|| {
        (0..cw)
            .any(|dx| t.pixel(2 + dx, 2 + ch / 2) != 0)
            .then_some(())
    })
    .expect("nothing drawn");
    let plain = t.pixels(2, 2, 5 * cw, ch);
    t.send_button(xlib::ButtonPress, 1, at(0), 0);
    t.send_motion(at(4), xlib::Button1Mask);
    t.send_button(xlib::ButtonRelease, 1, at(4), xlib::Button1Mask);
    // SAFETY: plain calls and a window of our own to receive the selection.
    unsafe {
        let dpy = t.dpy;
        wait(|| (xlib::XGetSelectionOwner(dpy, xlib::XA_PRIMARY) == t.win).then_some(()))
            .expect("rsterm didn't take PRIMARY");
        wait(|| (t.pixels(2, 2, 5 * cw, ch) != plain).then_some(()))
            .expect("selection wasn't highlighted");

        let root = xlib::XDefaultRootWindow(dpy);
        let me = xlib::XCreateSimpleWindow(dpy, root, 0, 0, 1, 1, 0, 0, 0);
        let utf8 = xlib::XInternAtom(dpy, c"UTF8_STRING".as_ptr(), xlib::False);
        let prop = xlib::XInternAtom(dpy, c"GOT".as_ptr(), xlib::False);
        let clipboard = xlib::XInternAtom(dpy, c"CLIPBOARD".as_ptr(), xlib::False);
        let fetch = |selection: xlib::Atom| {
            xlib::XConvertSelection(dpy, selection, utf8, prop, me, xlib::CurrentTime);
            xlib::XFlush(dpy);
            let notified = wait(|| {
                let mut ev: xlib::XEvent = std::mem::zeroed();
                (xlib::XCheckTypedWindowEvent(dpy, me, xlib::SelectionNotify, &mut ev) != 0)
                    .then_some(ev.selection)
            })
            .expect("no SelectionNotify");
            assert_eq!(notified.property, prop, "selection {selection}");
            let (mut kind, mut format, mut n, mut rest) = (0, 0, 0, 0);
            let mut data = ptr::null_mut();
            xlib::XGetWindowProperty(
                dpy,
                me,
                prop,
                0,
                1024,
                xlib::True,
                utf8,
                &mut kind,
                &mut format,
                &mut n,
                &mut rest,
                &mut data,
            );
            assert!(!data.is_null());
            let got = std::slice::from_raw_parts(data, n as usize).to_vec();
            xlib::XFree(data.cast());
            got
        };
        assert_eq!(fetch(xlib::XA_PRIMARY), b"hello");
        // Selecting alone leaves CLIPBOARD alone; Alt+c copies.
        assert_eq!(xlib::XGetSelectionOwner(dpy, clipboard), 0);
        t.key(x11::keysym::XK_c, xlib::Mod1Mask);
        xlib::XFlush(dpy);
        wait(|| (xlib::XGetSelectionOwner(dpy, clipboard) == t.win).then_some(()))
            .expect("Alt+c didn't take CLIPBOARD");
        assert_eq!(fetch(clipboard), b"hello");

        // Another client taking PRIMARY clears the highlight and drops our
        // copy, so Alt+c won't copy stale text onto CLIPBOARD.
        xlib::XSetSelectionOwner(dpy, xlib::XA_PRIMARY, me, xlib::CurrentTime);
        xlib::XSetSelectionOwner(dpy, clipboard, me, xlib::CurrentTime);
        xlib::XFlush(dpy);
        wait(|| (t.pixels(2, 2, 5 * cw, ch) == plain).then_some(()))
            .expect("SelectionClear didn't clear the highlight");
        t.key(x11::keysym::XK_c, xlib::Mod1Mask);
        xlib::XFlush(dpy);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(xlib::XGetSelectionOwner(dpy, clipboard), me);
    }
}

#[test]
fn wheel_and_shift_keys_scroll_history_and_the_wheel_scrolls_alt_screen_programs() {
    let Some(t) = Rsterm::start(
        "scroll",
        &format!("{CONFIG}{BINDINGS}"),
        &["-g", "40x10"],
        // A red line that ends up in history, a blue cell on the last row;
        // a key later, the alternate screen.
        "printf '\\033[41m  \\033[m\\n'; seq 20; printf '\\033[44m \\033[m'; \
         stty raw -echo; head -c 1 >/dev/null; printf '\\033[?1049h'; head -c 3 > got; sleep 30",
    ) else {
        return;
    };
    use x11::keysym::*;
    let attrs = t.attributes();
    let ch = (attrs.height - 4) / 10;
    let (red, blue) = (0xcd0000, 0x0000ee);
    let last_row = (4, 2 + 9 * ch + ch / 2);
    t.wait_pixel(last_row.0, last_row.1, blue);

    // 12 lines of history; the wheel goes 3 at a time.
    for _ in 0..4 {
        t.button(4, 0);
    }
    t.wait_pixel(4, 4, red);
    // A page at a time with Shift.
    t.button(5, xlib::ShiftMask);
    t.button(5, xlib::ShiftMask);
    t.wait_pixel(last_row.0, last_row.1, blue);
    t.key(XK_Home, xlib::ShiftMask);
    t.wait_pixel(4, 4, red);

    // Typing goes back down; this key takes the program to the alternate
    // screen, which is blank.
    t.key(XK_q, 0);
    t.wait_pixel(last_row.0, last_row.1, 0);
    t.wait_pixel(4, 4, 0);
    // No history there: the wheel scrolls the program with ^E. Ctrl and
    // the wheel is left unbound.
    t.button(4, xlib::ControlMask);
    t.button(5, 0);
    t.dir.wait_for("got", b"\x05\x05\x05");
}

#[test]
fn sixel_images_are_drawn_opaque_and_scale_with_zoom() {
    // 12 × 12, red but for its top right quarter, which P2=1 leaves unset.
    // A blue cell further on the row shows where the grid is and how wide
    // a cell.
    let sixel = "\\033P0;1;0q\"1;1;12;12#1;2;100;0;0#1!6~-!12~\\033\\\\";
    let Some(t) = Rsterm::start(
        "sixel",
        &format!("{CONFIG}[colors]\nbackground = \"#000000\"\n{BINDINGS}"),
        &["-A", "0.5"],
        &format!("printf '\\033[?25l\\033[1;5H\\033[44m \\033[0m\\033[H{sixel}'; sleep 30"),
    ) else {
        return;
    };
    const RED: c_ulong = 0xffff_0000;
    const BLUE: c_ulong = 0xff00_00ee;
    const BG: c_ulong = 0x8000_0000;
    // The grid's top left, the cell width and the image's size, once the
    // image is drawn as wide as `want` says.
    let measure = |want: &dyn Fn(i32, i32) -> bool| {
        wait(|| {
            let (w, h) = (80, 40);
            let px = t.raw_pixels(0, 0, w, h);
            let px = &px;
            let at = |c| (0..w * h).filter(move |&i| px[i as usize] == c);
            let blue = at(BLUE).map(|i| i % w).min()?;
            let (x0, y0) = (at(RED).map(|i| i % w).min()?, at(RED).map(|i| i / w).min()?);
            let x1 = at(RED).map(|i| i % w).max()?;
            let cw = (blue - x0) / 4;
            want(cw, x1 + 1 - x0).then_some((x0, y0, cw, x1 + 1 - x0))
        })
    };

    let (x0, y0, before, width) = measure(&|_, w| w == 12).expect("no image");
    // Opaque, though the background isn't; unset pixels show it.
    assert_eq!(t.raw_pixel(x0 + 4, y0 + 2), RED);
    assert_eq!(t.raw_pixel(x0 + 4, y0 + 10), RED);
    assert_eq!(t.raw_pixel(x0 + 10, y0 + 2), BG);
    assert_eq!(t.raw_pixel(x0 + width, y0 + 10), BG);

    // Zoomed in, it covers the same cells.
    t.key(x11::keysym::XK_Prior, xlib::ControlMask | xlib::ShiftMask);
    t.key(x11::keysym::XK_Prior, xlib::ControlMask | xlib::ShiftMask);
    let scaled = |cw: i32| 12 * cw / before;
    let zoomed = measure(&|cw, w| cw > before && w.abs_diff(scaled(cw)) <= 1);
    let (x0, y0, _, width) = zoomed.expect("not scaled");
    assert_eq!(t.raw_pixel(x0 + width - 3, y0 + 2), BG);
    assert_eq!(t.raw_pixel(x0 + width - 3, y0 + 12), RED);
}

#[test]
fn glyphs_wider_than_a_cell_are_drawn_whole() {
    // FontAwesome's folder, U+F07B, which Nerd Fonts reuse: wider than a
    // cell at this size. In red, so it's a run of its own, followed by a
    // blank cell the cursor sits on, then leaves to draw a green cell
    // below. Blue and magenta cells further on show where the grid is and
    // how wide a cell.
    if !Command::new("fc-list")
        .arg("FontAwesome")
        .output()
        .is_ok_and(|o| !o.stdout.is_empty())
    {
        return;
    }
    let Some(t) = Rsterm::start(
        "wide_glyph",
        CONFIG,
        &[],
        "printf '\\033[1;3H\\033[44m \\033[1;5H\\033[45m \\033[0m\\033[H\
         \\033[31m\\357\\201\\273\\033[0m \\033[D'; sleep 1; printf '\\033[2;1H\\033[42m \\033[0m'; sleep 30",
    ) else {
        return;
    };
    const RED: c_ulong = 0xcd0000;
    let (w, h) = (80, 30);
    let found = wait(|| {
        let px = &t.pixels(0, 0, w, h);
        let at = |c| {
            (0..w * h)
                .filter(move |&i| px[i as usize] == c)
                .map(move |i| i % w)
        };
        let blue = at(0x0000ee).min()?;
        let cw = (at(0xcd00cd).min()? - blue) / 2;
        let gx = blue - 2 * cw;
        // Past its own cell, once the cursor's gone from the next.
        at(0x00cd00).next()?;
        let right = at(RED).max()?;
        (right >= gx + cw).then_some(())
    });
    assert!(found.is_some(), "the glyph is cut off at its cell");
}
