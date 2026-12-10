//! The command line, parsed the way st's `arg.h` does it: flags bundle
//! (`-ai`), values attach or follow (`-fFont`, `-f Font`), `--` ends the
//! flags, and the first non-flag starts the command.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;

use crate::config::Config;
use crate::x::{self, Geometry};

pub const USAGE: &str = "\
usage: rsterm [-aiv] [-A alpha] [-c class] [-f font] [-g geometry] [-n name]
              [-o file] [-T title] [-t title] [-w windowid]
              [[-e] command [args ...]]
       rsterm [-aiv] [-A alpha] [-c class] [-f font] [-g geometry] [-n name]
              [-o file] [-T title] [-t title] [-w windowid]
              -l line [stty_args ...]";

/// What the command line asks for.
#[derive(Debug, PartialEq)]
#[allow(clippy::large_enum_variant, reason = "built once per run")]
pub enum Command {
    Run(Args),
    /// `-v`
    Version,
}

#[derive(Debug, Default, PartialEq)]
pub struct Args {
    /// `-a`: no alternate screen.
    pub no_alt_screen: bool,
    /// `-A`: background opacity.
    pub alpha: Option<f32>,
    /// `-c`: window class; `term_name` when unset.
    pub class: Option<String>,
    /// `-f`
    pub font: Option<String>,
    /// `-g`
    pub geometry: Option<Geometry>,
    /// `-i`: keep the window where `-g` put it.
    pub fixed: bool,
    /// `-n`: window instance name; `term_name` when unset.
    pub name: Option<String>,
    /// `-o`: copy all I/O here; `-` is stdout.
    pub io: Option<OsString>,
    /// `-l`: a serial line to use instead of a pty.
    pub line: Option<OsString>,
    /// `-t`/`-T`
    pub title: Option<String>,
    /// `-w`: window to embed into.
    pub embed: Option<u64>,
    /// What's left: the command to run, or with `-l`, stty arguments.
    pub command: Vec<OsString>,
}

impl Args {
    /// Applies the flags that override config settings.
    pub fn apply(&self, config: &mut Config) {
        if self.no_alt_screen {
            config.allow_alt_screen = false;
        }
        if let Some(font) = &self.font {
            config.font.clone_from(font);
        }
        if let Some(alpha) = self.alpha {
            config.alpha = alpha;
        }
        if let Some(g) = self.geometry {
            config.cols = g.cols.unwrap_or(config.cols);
            config.rows = g.rows.unwrap_or(config.rows);
        }
    }

    /// `-t`, else the command's name, else `rsterm`.
    pub fn title(&self) -> String {
        match (&self.title, self.command.first()) {
            (Some(title), _) => title.clone(),
            (None, Some(cmd)) if self.line.is_none() => cmd.to_string_lossy().into_owned(),
            _ => "rsterm".into(),
        }
    }
}

/// Parses arguments, without the program name.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut args = args.into_iter().peekable();
    let mut out = Args::default();

    while let Some(arg) = args.next_if(|a| a.len() > 1 && a.as_bytes()[0] == b'-') {
        if arg == "--" {
            break;
        }
        let bytes = &arg.as_bytes()[1..];
        for (i, &flag) in bytes.iter().enumerate() {
            let flag = flag as char;
            // The rest of this argument, else the next one.
            let mut value = || -> Result<OsString, String> {
                let rest = &bytes[i + 1..];
                if !rest.is_empty() {
                    return Ok(OsStr::from_bytes(rest).to_owned());
                }
                args.next().ok_or_else(|| format!("-{flag} needs a value"))
            };
            match flag {
                'a' => {
                    out.no_alt_screen = true;
                    continue;
                }
                'i' => {
                    out.fixed = true;
                    continue;
                }
                'v' => return Ok(Command::Version),
                'e' => {
                    out.command = args.collect();
                    return Ok(Command::Run(out));
                }
                'A' => {
                    let a = utf8(flag, value()?)?;
                    out.alpha = Some(a.parse().map_err(|_| format!("bad alpha {a:?}"))?);
                }
                'c' => out.class = Some(utf8(flag, value()?)?),
                'f' => out.font = Some(utf8(flag, value()?)?),
                'g' => {
                    let g = utf8(flag, value()?)?;
                    out.geometry =
                        Some(x::parse_geometry(&g).ok_or_else(|| format!("bad geometry {g:?}"))?);
                }
                'n' => out.name = Some(utf8(flag, value()?)?),
                'o' => out.io = Some(value()?),
                'l' => out.line = Some(value()?),
                't' | 'T' => out.title = Some(utf8(flag, value()?)?),
                'w' => out.embed = Some(window_id(&utf8(flag, value()?)?)?),
                _ => return Err(format!("unknown option -{flag}")),
            }
            // The value used up the rest of this argument.
            break;
        }
    }
    out.command = args.collect();
    Ok(Command::Run(out))
}

fn utf8(flag: char, value: OsString) -> Result<String, String> {
    value
        .into_string()
        .map_err(|v| format!("-{flag}: not valid UTF-8: {v:?}"))
}

/// Decimal, `0x` hex or `0` octal, like st's `strtol(s, NULL, 0)`.
fn window_id(s: &str) -> Result<u64, String> {
    let parsed = if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
    } else if s.len() > 1 && s.starts_with('0') {
        u64::from_str_radix(&s[1..], 8)
    } else {
        s.parse()
    };
    match parsed {
        Ok(id) if id != 0 => Ok(id),
        _ => Err(format!("bad window id {s:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        super::parse(args.iter().map(OsString::from))
    }

    fn run(args: &[&str]) -> Args {
        match parse(args) {
            Ok(Command::Run(a)) => a,
            other => panic!("{args:?}: {other:?}"),
        }
    }

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn no_args() {
        assert_eq!(run(&[]), Args::default());
    }

    #[test]
    fn values_attach_or_follow() {
        let a = run(&[
            "-fMono", "-c", "Cls", "-t", "T", "-TOther", "-n", "nm", "-o", "-",
        ]);
        assert_eq!(a.font.as_deref(), Some("Mono"));
        assert_eq!(a.class.as_deref(), Some("Cls"));
        assert_eq!(a.title.as_deref(), Some("Other"));
        assert_eq!(a.name.as_deref(), Some("nm"));
        assert_eq!(a.io, Some("-".into()));
    }

    #[test]
    fn bundled_flags() {
        let a = run(&["-aig", "100x30+1+2"]);
        assert!(a.no_alt_screen && a.fixed);
        let g = a.geometry.unwrap();
        assert_eq!(
            (g.cols, g.rows, g.x, g.y),
            (Some(100), Some(30), Some(1), Some(2))
        );
        // A value swallows the rest of its argument, flags or not.
        assert_eq!(run(&["-fai"]).font.as_deref(), Some("ai"));
    }

    #[test]
    fn command_after_flags_or_e() {
        assert_eq!(run(&["vim", "-a"]).command, os(&["vim", "-a"]));
        assert_eq!(
            run(&["-a", "-e", "vim", "-c", "q"]).command,
            os(&["vim", "-c", "q"])
        );
        assert_eq!(run(&["-ae", "sh"]).command, os(&["sh"]));
        assert_eq!(run(&["--", "-a"]).command, os(&["-a"]));
        assert_eq!(run(&["-", "x"]).command, os(&["-", "x"]));
        assert!(run(&["-e"]).command.is_empty());
    }

    #[test]
    fn serial_line() {
        let a = run(&["-l", "/dev/ttyS0", "cs7", "115200"]);
        assert_eq!(a.line, Some("/dev/ttyS0".into()));
        assert_eq!(a.command, os(&["cs7", "115200"]));
    }

    #[test]
    fn version_stops_parsing() {
        assert_eq!(parse(&["-v", "-?"]), Ok(Command::Version));
        assert_eq!(parse(&["-av"]), Ok(Command::Version));
    }

    #[test]
    fn errors() {
        for (args, want) in [
            (&["-x"][..], "unknown option -x"),
            (&["-f"], "-f needs a value"),
            (&["-a", "-g"], "-g needs a value"),
            (&["-g", "huge"], "bad geometry"),
            (&["-w", "nope"], "bad window id"),
            (&["-w", "0"], "bad window id"),
            (&["-A", "half"], "bad alpha"),
        ] {
            let err = parse(args).unwrap_err();
            assert!(err.contains(want), "{args:?}: {err}");
        }
    }

    #[test]
    fn window_ids() {
        assert_eq!(window_id("123"), Ok(123));
        assert_eq!(window_id("0x1a00003"), Ok(0x1a00003));
        assert_eq!(window_id("010"), Ok(8));
    }

    #[test]
    fn title_defaults() {
        assert_eq!(run(&[]).title(), "rsterm");
        assert_eq!(run(&["htop"]).title(), "htop");
        assert_eq!(run(&["-t", "x", "htop"]).title(), "x");
        assert_eq!(run(&["-l", "/dev/ttyS0", "9600"]).title(), "rsterm");
    }

    #[test]
    fn flags_override_config() {
        let mut c = Config::default();
        run(&["-a", "-f", "Terminus", "-g", "120", "-A0.8"]).apply(&mut c);
        assert!(!c.allow_alt_screen);
        assert_eq!(c.alpha, 0.8);
        assert_eq!(c.font, "Terminus");
        assert_eq!((c.cols, c.rows), (120, 24));
    }
}
