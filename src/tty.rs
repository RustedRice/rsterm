//! The pty, or with `-l` a serial line, and the program on the other end:
//! st's `ttynew`, `execsh`, `stty`, `ttyread`, `ttywriteraw`, `ttyresize`,
//! `ttyhangup`, `sendbreak` and `tprinter`.
//!
//! Unlike st, nothing here blocks or catches signals. The tty is
//! non-blocking and writes queue until it takes them, so the event loop
//! never stalls on a program that isn't reading; and the child's exit shows
//! up on a pidfd the loop polls, instead of a SIGCHLD handler that exits.

use std::ffi::{CStr, OsStr, OsString, c_char, c_int};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::{env, ptr};

use crate::config::Config;

/// Most bytes per write(2). From st: more can clog a serial line.
const WRITE_CHUNK: usize = 256;

/// The terminal's size, in cells and in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WinSize {
    pub cols: u16,
    pub rows: u16,
    pub width: u16,
    pub height: u16,
}

impl WinSize {
    fn raw(self) -> libc::winsize {
        libc::winsize {
            ws_row: self.rows,
            ws_col: self.cols,
            ws_xpixel: self.width,
            ws_ypixel: self.height,
        }
    }
}

/// What runs on the pty, and what it gets set in its environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub argv: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
}

/// The bits of the passwd entry `execsh` uses.
#[derive(Clone, Debug, PartialEq, Eq)]
struct User {
    name: OsString,
    home: OsString,
    shell: OsString,
}

impl Program {
    /// st's `execsh`: `command` if there is one, else the shell, run through
    /// `scroll` and/or `utmp` when they're set. The shell is `$SHELL`, else
    /// the passwd entry's, else `config.shell`.
    pub fn new(command: &[OsString], config: &Config) -> Result<Program, String> {
        let user = current_user()?;
        let shell = env::var_os("SHELL")
            .filter(|s| !s.is_empty())
            .or_else(|| Some(user.shell.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_else(|| config.shell.clone().into());
        Ok(Program::with(command, config, &user, shell))
    }

    fn with(command: &[OsString], config: &Config, user: &User, shell: OsString) -> Program {
        let argv = match (command, &config.scroll, &config.utmp) {
            ([_, ..], _, _) => command.to_vec(),
            ([], Some(scroll), utmp) => vec![
                scroll.into(),
                utmp.as_ref().map_or_else(|| shell.clone(), OsString::from),
            ],
            ([], None, Some(utmp)) => vec![utmp.into()],
            ([], None, None) => vec![shell.clone()],
        };
        let env = [
            ("LOGNAME", user.name.clone()),
            ("USER", user.name.clone()),
            ("SHELL", shell),
            ("HOME", user.home.clone()),
            ("TERM", config.term_name.clone().into()),
        ];
        Program {
            argv,
            env: env.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        }
    }
}

fn current_user() -> Result<User, String> {
    let mut buf = vec![0 as c_char; 1024];
    loop {
        // SAFETY: passwd is plain old data; getpwuid_r fills it in.
        let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found = ptr::null_mut();
        // SAFETY: every pointer is valid for the call and `buf.len()` is
        // the buffer's real size.
        let rc = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                &mut pw,
                buf.as_mut_ptr(),
                buf.len(),
                &mut found,
            )
        };
        if rc == libc::ERANGE {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if rc != 0 {
            return Err(format!("getpwuid: {}", io::Error::from_raw_os_error(rc)));
        }
        if found.is_null() {
            return Err("who are you?".into());
        }
        let field = |p: *const c_char| {
            if p.is_null() {
                return OsString::new();
            }
            // SAFETY: non-null passwd strings are NUL-terminated and live in
            // `buf`, which outlives this closure.
            OsStr::from_bytes(unsafe { CStr::from_ptr(p) }.to_bytes()).to_owned()
        };
        return Ok(User {
            name: field(pw.pw_name),
            home: field(pw.pw_dir),
            shell: field(pw.pw_shell),
        });
    }
}

/// The pty master or serial line, and the child on the other end.
#[derive(Debug)]
pub struct Tty {
    /// Non-blocking.
    file: File,
    /// `None` on a serial line.
    child: Option<Child>,
    /// The child's pidfd: readable once it has exited.
    pidfd: Option<OwnedFd>,
    /// Bytes queued by `write` that the tty hasn't taken yet.
    pending: Vec<u8>,
}

impl Tty {
    /// Opens a pty of `size` and starts `program` on it, as the leader of a
    /// new session with the pty as its controlling terminal.
    pub fn spawn(program: &Program, size: WinSize) -> Result<Tty, String> {
        let (argv0, args) = program.argv.split_first().expect("argv can't be empty");
        let (master, slave) = openpty(size).map_err(|e| format!("openpty: {e}"))?;
        let stdio = || -> Result<Stdio, String> {
            Ok(slave
                .try_clone()
                .map_err(|e| format!("dup pty: {e}"))?
                .into())
        };
        let mut cmd = Command::new(argv0);
        cmd.args(args)
            .env_remove("COLUMNS")
            .env_remove("LINES")
            .env_remove("TERMCAP")
            .envs(program.env.iter().map(|(k, v)| (k, v)))
            .stdin(stdio()?)
            .stdout(stdio()?)
            .stderr(stdio()?);
        // SAFETY: signal, setsid and ioctl are async-signal-safe, and the
        // closure touches nothing but them.
        unsafe {
            cmd.pre_exec(|| {
                // Reset signals the parent (e.g. a launcher or nohup) may
                // have ignored, as st's execsh does, so SIGHUP on close and
                // job control reach the child.
                for sig in [
                    libc::SIGCHLD,
                    libc::SIGHUP,
                    libc::SIGINT,
                    libc::SIGQUIT,
                    libc::SIGTERM,
                    libc::SIGALRM,
                ] {
                    libc::signal(sig, libc::SIG_DFL);
                }
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("{}: {e}", argv0.to_string_lossy()))?;
        // `cmd` holds copies of the slave: drop them, or reads never see
        // the child's side close.
        drop(cmd);
        let pidfd = pidfd_open(child.id()).map_err(|e| format!("pidfd_open: {e}"))?;
        Ok(Tty {
            file: master,
            child: Some(child),
            pidfd: Some(pidfd),
            pending: Vec::new(),
        })
    }

    /// `-l`: opens the serial line `line` and sets it up by running
    /// `stty_cmd` (a shell command, `stty_args` in the config) with
    /// `extra` appended, on the line.
    pub fn open_line(line: &OsStr, stty_cmd: &str, extra: &[OsString]) -> Result<Tty, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
            .open(line)
            .map_err(|e| format!("open line {}: {e}", line.to_string_lossy()))?;
        let mut sh = OsString::from(stty_cmd);
        for arg in extra {
            sh.push(" ");
            sh.push(arg);
        }
        let stdin = file.try_clone().map_err(|e| format!("dup line: {e}"))?;
        let status = Command::new("/bin/sh")
            .arg("-c")
            .arg(&sh)
            .stdin(stdin)
            .status()
            .map_err(|e| format!("/bin/sh: {e}"))?;
        if !status.success() {
            return Err(format!("{}: {status}", sh.to_string_lossy()));
        }
        Ok(Tty {
            file,
            child: None,
            pidfd: None,
            pending: Vec::new(),
        })
    }

    /// Poll for reading, and for writing while `wants_write`.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }

    /// Readable once the child has exited; `None` on a serial line.
    pub fn child_fd(&self) -> Option<BorrowedFd<'_>> {
        self.pidfd.as_ref().map(AsFd::as_fd)
    }

    /// Reads output. 0 means the other side hung up; `WouldBlock` that
    /// there's nothing yet.
    pub fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.file.read(buf) {
                // Linux reports a pty with no slave open as EIO.
                Err(e) if e.raw_os_error() == Some(libc::EIO) => return Ok(0),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                r => return r,
            }
        }
    }

    /// Queues `bytes` and writes what the tty will take now. The rest goes
    /// out on `flush` once the fd polls writable.
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.pending.extend_from_slice(bytes);
        self.flush()
    }

    pub fn wants_write(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Writes queued bytes until done or the tty is full. Once the other
    /// side has hung up, they're dropped.
    pub fn flush(&mut self) -> io::Result<()> {
        let mut done = 0;
        let result = loop {
            let chunk = &self.pending[done..(done + WRITE_CHUNK).min(self.pending.len())];
            if chunk.is_empty() {
                break Ok(());
            }
            match self.file.write(chunk) {
                Ok(0) => break Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    done += n;
                    if n < chunk.len() {
                        // Full: wait to poll writable.
                        break Ok(());
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break Ok(()),
                // The program is gone, as `read` reports with 0: there's
                // no one to write to, and its exit is on the way.
                Err(e) if e.raw_os_error() == Some(libc::EIO) => {
                    done = self.pending.len();
                    break Ok(());
                }
                Err(e) => break Err(e),
            }
        };
        self.pending.drain(..done);
        result
    }

    /// Tells the tty, and so the program, the new size.
    pub fn resize(&self, size: WinSize) -> io::Result<()> {
        set_winsize(self.file.as_fd(), size)
    }

    /// SIGHUP to the child, as when the window is closed.
    pub fn hangup(&self) -> io::Result<()> {
        let Some(pidfd) = &self.pidfd else {
            return Ok(());
        };
        // SAFETY: plain syscall on an fd we own; a null siginfo is allowed.
        let rc = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                pidfd.as_raw_fd(),
                libc::SIGHUP,
                ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        match rc {
            0 => Ok(()),
            // Already exited: nothing to hang up.
            _ if io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub fn send_break(&self) -> io::Result<()> {
        // SAFETY: plain call on an fd we own.
        cvt(unsafe { libc::tcsendbreak(self.file.as_raw_fd(), 0) }).map(drop)
    }

    /// The child's exit status, once `child_fd` is readable. Always `None`
    /// on a serial line.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        match &mut self.child {
            Some(child) => child.try_wait(),
            None => Ok(None),
        }
    }
}

/// A pty master (non-blocking) and slave of `size`, neither inherited
/// across exec: `spawn` hands the slave over as stdio explicitly.
fn openpty(size: WinSize) -> io::Result<(File, OwnedFd)> {
    let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC | libc::O_NONBLOCK;
    // SAFETY: plain call; the fd is checked before it's wrapped.
    let master = unsafe { OwnedFd::from_raw_fd(cvt(libc::posix_openpt(flags))?) };
    let m = master.as_raw_fd();
    // SAFETY: plain calls on an fd we own.
    unsafe {
        cvt(libc::grantpt(m))?;
        cvt(libc::unlockpt(m))?;
    }
    let mut name = [0 as c_char; 128];
    // SAFETY: `name` is writable for its whole length.
    let rc = unsafe { libc::ptsname_r(m, name.as_mut_ptr(), name.len()) };
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc));
    }
    // SAFETY: ptsname_r succeeded, so `name` is NUL-terminated.
    let path = OsStr::from_bytes(unsafe { CStr::from_ptr(name.as_ptr()) }.to_bytes());
    // std opens with O_CLOEXEC.
    let slave = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open(path)?;
    set_winsize(slave.as_fd(), size)?;
    Ok((File::from(master), slave.into()))
}

fn set_winsize(fd: BorrowedFd, size: WinSize) -> io::Result<()> {
    // SAFETY: TIOCSWINSZ reads a winsize, which outlives the call.
    cvt(unsafe { libc::ioctl(fd.as_raw_fd(), libc::TIOCSWINSZ, &size.raw()) }).map(drop)
}

fn pidfd_open(pid: u32) -> io::Result<OwnedFd> {
    // SAFETY: plain syscall; pidfds are close-on-exec.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a fresh fd that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd as c_int) })
}

fn cvt(rc: c_int) -> io::Result<c_int> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc)
    }
}

/// Where the printer goes: the `-o` file, else stdout, as in st. Bytes go
/// straight out, unbuffered. A failed write is reported and turns it off.
#[derive(Debug)]
pub struct Printer(Option<File>);

impl Printer {
    /// `-o`'s file, which `-` or `None` make stdout. Unlike st, a file that
    /// can't be opened stops startup, and an existing one is truncated.
    pub fn open(path: Option<&OsStr>) -> Result<Printer, String> {
        let file = match path {
            None => stdout(),
            Some(p) if p == "-" => stdout(),
            Some(p) => File::create(p),
        };
        let file = file.map_err(|e| format!("{}: {e}", path.unwrap_or("-".as_ref()).display()))?;
        Ok(Printer(Some(file)))
    }

    pub fn write(&mut self, bytes: &[u8]) {
        let Some(file) = &mut self.0 else { return };
        if let Err(e) = file.write_all(bytes) {
            eprintln!("rsterm: printer: {e}");
            self.0 = None;
        }
    }
}

/// An unbuffered handle on stdout.
fn stdout() -> io::Result<File> {
    Ok(io::stdout().as_fd().try_clone_to_owned()?.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::time::{Duration, Instant};

    const SIZE: WinSize = WinSize {
        cols: 100,
        rows: 30,
        width: 600,
        height: 390,
    };

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    fn sh(script: &str) -> Program {
        Program {
            argv: os(&["/bin/sh", "-c", script]),
            env: vec![("TERM".into(), "st-256color".into())],
        }
    }

    /// Waits for `fd` to poll `events`; false on timeout.
    fn wait(fd: BorrowedFd, events: libc::c_short) -> bool {
        let mut p = libc::pollfd {
            fd: fd.as_raw_fd(),
            events,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        unsafe { libc::poll(&mut p, 1, 5000) > 0 }
    }

    /// Everything the child writes, until it hangs up.
    fn read_all(tty: &mut Tty) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut out = Vec::new();
        let mut buf = [0; 4096];
        while Instant::now() < deadline {
            wait(tty.fd(), libc::POLLIN);
            match tty.read(&mut buf) {
                Ok(0) => return String::from_utf8_lossy(&out).into_owned(),
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => panic!("read: {e}"),
            }
        }
        panic!("no hangup; got {:?}", String::from_utf8_lossy(&out));
    }

    /// Reads until `want` shows up.
    fn read_until(fd: &mut impl Read, raw: BorrowedFd, want: &str) -> String {
        let mut out = Vec::new();
        let mut buf = [0; 4096];
        while !String::from_utf8_lossy(&out).contains(want) {
            assert!(
                wait(raw, libc::POLLIN),
                "timed out; got {:?}",
                String::from_utf8_lossy(&out)
            );
            match fd.read(&mut buf) {
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => panic!("read: {e}"),
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn exit_status(tty: &mut Tty) -> ExitStatus {
        assert!(
            wait(tty.child_fd().unwrap(), libc::POLLIN),
            "child didn't exit"
        );
        tty.try_wait()
            .unwrap()
            .expect("pidfd readable but no status")
    }

    fn user() -> User {
        User {
            name: "vincent".into(),
            home: "/home/vincent".into(),
            shell: "/bin/zsh".into(),
        }
    }

    #[test]
    fn program_is_the_command_else_the_shell() {
        let mut c = Config::default();
        let argv =
            |c: &Config, cmd: &[&str]| Program::with(&os(cmd), c, &user(), "/bin/zsh".into()).argv;
        assert_eq!(argv(&c, &[]), os(&["/bin/zsh"]));
        assert_eq!(argv(&c, &["vim", "x"]), os(&["vim", "x"]));
        c.utmp = Some("utmp".into());
        assert_eq!(argv(&c, &[]), os(&["utmp"]));
        c.scroll = Some("scroll".into());
        assert_eq!(argv(&c, &[]), os(&["scroll", "utmp"]));
        c.utmp = None;
        assert_eq!(argv(&c, &[]), os(&["scroll", "/bin/zsh"]));
        assert_eq!(argv(&c, &["htop"]), os(&["htop"]));
    }

    #[test]
    fn program_env() {
        let p = Program::with(&[], &Config::default(), &user(), "/bin/zsh".into());
        let get = |k: &str| p.env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert_eq!(get("USER"), Some("vincent".into()));
        assert_eq!(get("LOGNAME"), Some("vincent".into()));
        assert_eq!(get("HOME"), Some("/home/vincent".into()));
        assert_eq!(get("SHELL"), Some("/bin/zsh".into()));
        assert_eq!(get("TERM"), Some("st-256color".into()));
    }

    #[test]
    fn current_user_is_found() {
        let u = current_user().unwrap();
        assert!(!u.name.is_empty());
    }

    #[test]
    fn runs_on_its_own_controlling_tty() {
        let mut tty =
            Tty::spawn(&sh("exec </dev/tty && echo \"$TERM\" && stty size"), SIZE).unwrap();
        assert_eq!(read_all(&mut tty), "st-256color\r\n30 100\r\n");
        assert!(exit_status(&mut tty).success());
    }

    #[test]
    fn exit_status_comes_through() {
        let mut tty = Tty::spawn(&sh("exit 3"), SIZE).unwrap();
        assert_eq!(exit_status(&mut tty).code(), Some(3));
    }

    #[test]
    fn writes_after_a_hangup_are_dropped() {
        let mut tty = Tty::spawn(&sh("exit 0"), SIZE).unwrap();
        read_all(&mut tty);
        exit_status(&mut tty);
        tty.write(b"too late").unwrap();
        assert!(!tty.wants_write());
    }

    #[test]
    fn exec_failure_is_an_error() {
        let p = Program {
            argv: os(&["/nonexistent/prog"]),
            env: vec![],
        };
        let err = Tty::spawn(&p, SIZE).unwrap_err();
        assert!(err.starts_with("/nonexistent/prog: "), "{err}");
    }

    #[test]
    fn writes_and_resizes() {
        let mut tty = Tty::spawn(&sh("read x; echo \"got $x\"; stty size"), SIZE).unwrap();
        tty.resize(WinSize {
            cols: 120,
            rows: 40,
            ..SIZE
        })
        .unwrap();
        tty.write(b"hi\n").unwrap();
        assert!(!tty.wants_write());
        let out = read_all(&mut tty);
        assert!(out.ends_with("got hi\r\n40 120\r\n"), "{out:?}");
    }

    /// A program that doesn't read can't block us: writes queue instead.
    #[test]
    fn writes_never_block() {
        let mut tty = Tty::spawn(&sh("stty raw -echo; echo ready; exec sleep 30"), SIZE).unwrap();
        let raw = tty.file.try_clone().unwrap();
        read_until(&mut tty.file, raw.as_fd(), "ready");
        let big = vec![b'x'; 1 << 20];
        tty.write(&big).unwrap();
        assert!(tty.wants_write());
        let queued = tty.pending.len();
        assert!(queued > 0 && queued < big.len());
        tty.flush().unwrap();
        assert_eq!(tty.pending.len(), queued);
        tty.hangup().unwrap();
        assert_eq!(exit_status(&mut tty).signal(), Some(libc::SIGHUP));
        tty.hangup().unwrap();
    }

    #[test]
    fn serial_line() {
        // A pty's slave end stands in for the serial line.
        let (mut far, near) = openpty(SIZE).unwrap();
        let path = std::fs::read_link(format!("/proc/self/fd/{}", near.as_raw_fd())).unwrap();
        let mut line = Tty::open_line(path.as_os_str(), "stty raw", &os(&["-echo"])).unwrap();
        assert!(line.child_fd().is_none());
        line.write(b"ping").unwrap();
        let raw = far.try_clone().unwrap();
        assert_eq!(read_until(&mut far, raw.as_fd(), "ping"), "ping");
        assert_eq!(line.try_wait().unwrap(), None);

        let err = Tty::open_line(path.as_os_str(), "stty", &os(&["nonsense"])).unwrap_err();
        assert!(err.starts_with("stty nonsense: exit status"), "{err}");
        let err = Tty::open_line("/nonexistent".as_ref(), "stty", &[]).unwrap_err();
        assert!(err.starts_with("open line /nonexistent: "), "{err}");
    }

    #[test]
    fn printer_writes_through() {
        let path = env::temp_dir().join(format!("rsterm-printer-{}", std::process::id()));
        std::fs::write(&path, "old contents").unwrap();
        let mut p = Printer::open(Some(path.as_os_str())).unwrap();
        p.write(b"abc");
        p.write(b"def");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "abcdef");
        std::fs::remove_file(&path).unwrap();

        assert!(Printer::open(Some("/nonexistent/x".as_ref())).is_err());
        // A full device fails the write, which turns the printer off.
        let mut full = Printer::open(Some("/dev/full".as_ref())).unwrap();
        full.write(b"x");
        assert!(full.0.is_none());
    }
}
