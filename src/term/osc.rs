//! String sequences: OSC (`ESC ]`), DCS (`ESC P`), APC (`ESC _`), PM
//! (`ESC ^`) and the old title sequence `ESC k`, ended by ST (`ESC \`) or,
//! as xterm, BEL. OSC and `ESC k` are kept until they end; of DCS, only
//! sixel images do anything, and they're decoded as they come in.

use std::borrow::Cow;

use super::csi::strtol;
use super::sixel::Decoder;
use super::{CURSOR_COLOR, DEFAULT_BG, DEFAULT_FG, Esc, Host, PALETTE_LEN, Term, warn};

const MAX_ARGS: usize = 16;

/// Longer OSCs are ignored. Generous for OSC 52's clipboard.
const MAX_STR: usize = 4 << 20;

/// A DCS's parameters before its final byte: longer, it's no sixel.
const MAX_DCS_PARAMS: usize = 32;

#[derive(Debug, Default)]
pub(super) struct StrSeq {
    /// `]`, `P`, `_`, `^` or `k`.
    kind: u8,
    body: Body,
}

#[derive(Debug)]
enum Body {
    /// The string so far; for a DCS, only its parameters.
    Text(Vec<u8>),
    Sixel(Box<Decoder>),
    /// The rest goes nowhere: too long, or nothing we do.
    Ignored,
}

impl Default for Body {
    fn default() -> Self {
        Body::Text(Vec::new())
    }
}

impl StrSeq {
    /// Lets go of what's been kept: the sequence won't be acted on.
    pub(super) fn drop_body(&mut self) {
        self.body = Body::Ignored;
    }
}

/// OSC 10, 11 and 12, in order: the palette entry and its name.
const DYNAMIC_COLORS: [(u16, &str); 3] = [
    (DEFAULT_FG, "foreground"),
    (DEFAULT_BG, "background"),
    (CURSOR_COLOR, "cursor"),
];

impl Term {
    pub(super) fn str_start(&mut self, kind: u8) {
        let body = match kind {
            b']' | b'P' | b'k' => Body::default(),
            _ => Body::Ignored,
        };
        self.strseq = StrSeq { kind, body };
        self.esc.insert(Esc::STR);
    }

    /// One character of a string sequence, encoded.
    pub(super) fn str_push(&mut self, bytes: &[u8]) {
        match &mut self.strseq.body {
            Body::Ignored => {}
            Body::Sixel(decoder) => bytes.iter().for_each(|&b| decoder.push(b)),
            Body::Text(buf) if self.strseq.kind == b'P' => match bytes {
                [b'0'..=b'9' | b';'] if buf.len() < MAX_DCS_PARAMS => buf.push(bytes[0]),
                b"q" => {
                    let params = std::mem::take(buf);
                    self.strseq.body = match self.sixel_start(&params) {
                        Some(decoder) => Body::Sixel(decoder),
                        None => Body::Ignored,
                    }
                }
                _ => self.strseq.body = Body::Ignored,
            },
            Body::Text(buf) if buf.len() + bytes.len() > MAX_STR => {
                warn(format_args!(
                    "string sequence ESC{} over {MAX_STR} bytes ignored",
                    char::from(self.strseq.kind)
                ));
                self.strseq.body = Body::Ignored;
            }
            Body::Text(buf) => buf.extend_from_slice(bytes),
        }
    }

    /// st's `strhandle`: acts on a finished string sequence.
    pub(super) fn str_handle(&mut self, host: &mut dyn Host) {
        self.esc.remove(Esc::STR_END | Esc::STR);
        let StrSeq { kind, body } = std::mem::take(&mut self.strseq);
        let buf = match body {
            Body::Text(buf) => buf,
            Body::Sixel(decoder) => return self.sixel_finish(*decoder),
            Body::Ignored => return,
        };
        // As in C, a NUL ends the string.
        let all = &buf[..];
        let buf = match all.iter().position(|&b| b == 0) {
            Some(nul) => &all[..nul],
            None => all,
        };
        let args: Vec<&[u8]> = if buf.is_empty() {
            Vec::new()
        } else {
            buf.split(|&b| b == b';').take(MAX_ARGS).collect()
        };
        let par = args.first().map_or(0, |a| strtol(a).0);
        // Everything after the first `;`, separators and all.
        let rest = || text(&buf[args[0].len() + 1..]);

        match kind {
            b']' => match par {
                0..=2 if args.len() > 1 => {
                    if par != 2 {
                        host.set_icon_title(&rest());
                    }
                    if par != 1 {
                        host.set_title(Some(&rest()));
                    }
                    return;
                }
                0..=2 => return,
                // A hyperlink: `8 ; params ; URI`, where the URI may hold `;`.
                8 => {
                    let rest = &buf[args[0].len()..];
                    let mut parts = rest.splitn(3, |&b| b == b';');
                    match (parts.next(), parts.next(), parts.next()) {
                        (Some([]), Some(params), Some(uri)) => self.set_link(params, uri),
                        _ => self.str_unknown(kind, all),
                    }
                    return;
                }
                // Set the clipboard.
                52 => {
                    if args.len() > 2 && self.settings.allow_window_ops {
                        host.set_clipboard(&String::from_utf8_lossy(&base64_decode(args[2])));
                    }
                    return;
                }
                // Set or query the foreground, background or cursor color.
                10..=12 if args.len() >= 2 => {
                    let (index, name) = DYNAMIC_COLORS[(par - 10) as usize];
                    let spec = text(args[1]);
                    if spec == "?" {
                        self.color_reply(&par.to_string(), index.into(), host);
                    } else if !host.set_color(index.into(), Some(&spec)) {
                        warn(format_args!("invalid {name} color: {spec}"));
                    } else {
                        self.redraw();
                    }
                    return;
                }
                // Set or query a palette entry, or reset one, or all.
                4 | 104 => {
                    if par == 104 && args.get(1).is_none_or(|a| a.is_empty()) {
                        host.reset_colors();
                        self.redraw();
                        return;
                    }
                    let spec = match (par, args.get(2)) {
                        (4, Some(spec)) => Some(text(spec)),
                        (4, None) => return self.str_unknown(kind, all),
                        _ => None,
                    };
                    let spec = spec.as_deref();
                    let j = args
                        .get(1)
                        .and_then(|a| match strtol(a) {
                            (v, len) if len > 0 => Some(v),
                            _ => None,
                        })
                        .unwrap_or(-1);
                    let index = usize::try_from(j).ok().filter(|&j| j < PALETTE_LEN);
                    match (index, spec) {
                        (Some(index), Some("?")) => {
                            self.color_reply(&format!("4;{j}"), index, host)
                        }
                        (Some(index), _) if host.set_color(index, spec) => self.redraw(),
                        _ => warn(format_args!(
                            "invalid color {j}: {}",
                            spec.unwrap_or("(none)")
                        )),
                    }
                    return;
                }
                // Reset the foreground, background or cursor color.
                110..=112 if args.len() == 1 => {
                    let (index, name) = DYNAMIC_COLORS[(par - 110) as usize];
                    if host.set_color(index.into(), None) {
                        self.redraw();
                    } else {
                        warn(format_args!("{name} color not found"));
                    }
                    return;
                }
                _ => {}
            },
            // The old title sequence.
            b'k' => return host.set_title(Some(&text(buf))),
            // A DCS that wasn't a sixel image, or had no final byte.
            b'P' => return,
            _ => {}
        }
        self.str_unknown(kind, all);
    }

    fn str_unknown(&self, kind: u8, buf: &[u8]) {
        warn(format_args!(
            "unknown str ESC{}{}ESC\\",
            char::from(kind),
            buf.escape_ascii()
        ));
    }

    /// The reply to a color query: `ESC ] <num> ; rgb:rrrr/gggg/bbbb BEL`,
    /// where `num` is `4;<index>` for OSC 4 and 10–12 for the others.
    fn color_reply(&mut self, num: &str, index: usize, host: &mut dyn Host) {
        let [r, g, b] = host.color(index);
        let reply = format!("\x1b]{num};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x07");
        self.send(reply.as_bytes(), true, host);
    }
}

fn text(bytes: &[u8]) -> Cow<'_, str> {
    String::from_utf8_lossy(bytes)
}

/// st's `base64dec`, which is lenient: unprintable bytes are skipped, a
/// short last group is taken as padded, and other junk decodes as `A`.
fn base64_decode(src: &[u8]) -> Vec<u8> {
    fn digit(c: u8) -> i32 {
        match c {
            b'A'..=b'Z' => (c - b'A').into(),
            b'a'..=b'z' => (c - b'a' + 26).into(),
            b'0'..=b'9' => (c - b'0' + 52).into(),
            b'+' => 62,
            b'/' => 63,
            b'=' => -1,
            _ => 0,
        }
    }
    let mut src = src
        .iter()
        .copied()
        .filter(|c| (0x20..0x7f).contains(c))
        .peekable();
    let mut out = Vec::new();
    while src.peek().is_some() {
        let mut next = || digit(src.next().unwrap_or(b'='));
        let [a, b, c, d] = [next(), next(), next(), next()];
        if a == -1 || b == -1 {
            break;
        }
        out.push(((a << 2) | ((b & 0x30) >> 4)) as u8);
        if c == -1 {
            break;
        }
        out.push((((b & 0x0f) << 4) | ((c & 0x3c) >> 2)) as u8);
        if d == -1 {
            break;
        }
        out.push((((c & 0x03) << 6) | d) as u8);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64() {
        assert_eq!(base64_decode(b""), b"");
        assert_eq!(base64_decode(b"YQ=="), b"a");
        assert_eq!(base64_decode(b"YWI="), b"ab");
        assert_eq!(base64_decode(b"YWJj"), b"abc");
        assert_eq!(base64_decode(b"YWJjZA"), b"abcd");
    }
}
