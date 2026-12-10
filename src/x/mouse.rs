//! Mouse reporting: st's `mousereport`, the bytes a program that asked for
//! the mouse gets for presses, releases and motion.

use crate::bindings::{CONTROL, MOD1, SHIFT};
use crate::term::WinMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseEvent {
    Press(u32),
    Release(u32),
    Motion,
}

/// What reporting needs to remember between events.
#[derive(Debug, Default)]
pub struct MouseReporter {
    /// Buttons 1–11 held, bit `n - 1` for button `n`.
    held: u32,
    /// The cell of the last report, so motion within a cell isn't sent.
    last: (usize, usize),
}

impl MouseReporter {
    /// Tracks which buttons are held. Called for every press and release,
    /// reported or not.
    pub fn track(&mut self, ev: MouseEvent) {
        match ev {
            MouseEvent::Press(b @ 1..=11) => self.held |= 1 << (b - 1),
            MouseEvent::Release(b @ 1..=11) => self.held &= !(1 << (b - 1)),
            _ => {}
        }
    }

    /// The report for `ev` at cell `(col, row)` with X modifier `state`
    /// under the terminal's `mode`; `None` when there's nothing to send.
    pub fn report(
        &mut self,
        ev: MouseEvent,
        (col, row): (usize, usize),
        state: u32,
        mode: WinMode,
    ) -> Option<Vec<u8>> {
        let release = matches!(ev, MouseEvent::Release(_));
        let (button, mut code) = match ev {
            MouseEvent::Motion => {
                if (col, row) == self.last
                    || !mode.intersects(WinMode::MOUSE_MOTION | WinMode::MOUSE_MANY)
                    // 1002 reports motion only while a button is held.
                    || (mode.contains(WinMode::MOUSE_MOTION) && self.held == 0)
                {
                    return None;
                }
                // The lowest button held, or 12 for none.
                let lowest = (1..=11).find(|b| self.held & (1 << (b - 1)) != 0);
                (lowest.unwrap_or(12), 32)
            }
            MouseEvent::Press(b) | MouseEvent::Release(b) => {
                if !(1..=11).contains(&b)
                    || (release && (mode.contains(WinMode::MOUSE_X10) || b == 4 || b == 5))
                {
                    // Only 1–11 can be encoded; X10 doesn't report releases,
                    // and the wheel has none.
                    return None;
                }
                (b, 0)
            }
        };
        self.last = (col, row);

        let sgr = mode.contains(WinMode::MOUSE_SGR);
        code += match button {
            // Motion with no button is sent as a release.
            12 => 3,
            _ if release && !sgr => 3,
            8.. => 128 + button - 8,
            4.. => 64 + button - 4,
            _ => button - 1,
        };
        if !mode.contains(WinMode::MOUSE_X10) {
            let bit = |mask: u32, v: u32| if state & mask != 0 { v } else { 0 };
            code += bit(SHIFT, 4) + bit(MOD1, 8) + bit(CONTROL, 16);
        }

        if sgr {
            let end = if release { 'm' } else { 'M' };
            Some(format!("\x1b[<{code};{};{}{end}", col + 1, row + 1).into_bytes())
        } else if col < 223 && row < 223 {
            // 32 + code fits a byte: code is at most 32 + 131 + 28.
            Some(vec![
                0x1b,
                b'[',
                b'M',
                32 + code as u8,
                33 + col as u8,
                33 + row as u8,
            ])
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use MouseEvent::*;

    fn run(
        m: &mut MouseReporter,
        ev: MouseEvent,
        at: (usize, usize),
        mode: WinMode,
    ) -> Option<String> {
        m.track(ev);
        m.report(ev, at, 0, mode)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    #[test]
    fn x11_encoding() {
        let mut m = MouseReporter::default();
        let mode = WinMode::MOUSE_BUTTON;
        assert_eq!(
            run(&mut m, Press(1), (0, 0), mode).as_deref(),
            Some("\x1b[M !!")
        );
        assert_eq!(
            run(&mut m, Release(1), (2, 3), mode).as_deref(),
            Some("\x1b[M##$")
        );
        assert_eq!(
            run(&mut m, Press(4), (0, 0), mode).as_deref(),
            Some("\x1b[M`!!")
        );
        // No wheel releases, and no motion in 1000.
        assert_eq!(run(&mut m, Release(4), (0, 0), mode), None);
        assert_eq!(run(&mut m, Motion, (5, 5), mode), None);
        // Past column 222 the old encoding can't say where.
        assert_eq!(run(&mut m, Press(1), (223, 0), mode), None);
    }

    #[test]
    fn sgr_encoding_and_modifiers() {
        let mut m = MouseReporter::default();
        let mode = WinMode::MOUSE_BUTTON | WinMode::MOUSE_SGR;
        m.track(Press(3));
        let r = m.report(Press(3), (299, 9), SHIFT | CONTROL, mode).unwrap();
        assert_eq!(r, b"\x1b[<22;300;10M");
        m.track(Release(3));
        assert_eq!(
            m.report(Release(3), (299, 9), 0, mode).unwrap(),
            b"\x1b[<2;300;10m"
        );
        assert_eq!(
            m.report(Press(10), (0, 0), MOD1, mode).unwrap(),
            b"\x1b[<138;1;1M"
        );
        assert_eq!(m.report(Press(12), (0, 0), 0, mode), None);
    }

    #[test]
    fn x10_has_no_releases_or_modifiers() {
        let mut m = MouseReporter::default();
        let mode = WinMode::MOUSE_X10;
        assert_eq!(
            m.report(Press(1), (0, 0), SHIFT, mode).unwrap(),
            b"\x1b[M !!"
        );
        assert_eq!(m.report(Release(1), (0, 0), 0, mode), None);
    }

    #[test]
    fn motion() {
        let mut m = MouseReporter::default();
        let drag = WinMode::MOUSE_MOTION | WinMode::MOUSE_SGR;
        // 1002: only while a button is held.
        assert_eq!(run(&mut m, Motion, (1, 1), drag), None);
        run(&mut m, Press(2), (1, 1), drag);
        // Not again for the same cell.
        assert_eq!(run(&mut m, Motion, (1, 1), drag), None);
        assert_eq!(
            run(&mut m, Motion, (2, 1), drag).as_deref(),
            Some("\x1b[<33;3;2M")
        );
        run(&mut m, Release(2), (2, 1), drag);
        assert_eq!(run(&mut m, Motion, (3, 1), drag), None);

        // 1003: always, as a release when nothing is held.
        let any = WinMode::MOUSE_MANY | WinMode::MOUSE_SGR;
        assert_eq!(
            run(&mut m, Motion, (4, 1), any).as_deref(),
            Some("\x1b[<35;5;2M")
        );
    }
}
