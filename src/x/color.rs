//! Which colors a cell is drawn in: the part of st's
//! `xdrawglyphfontspecs` that needs no display, and the 256-color palette's
//! fixed entries (`xloadcolor`).

use crate::term::{Attr, Color, DEFAULT_BG, DEFAULT_FG};

/// 16-bit RGBA, as XRender takes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgba {
    pub r: u16,
    pub g: u16,
    pub b: u16,
    pub a: u16,
}

impl Rgba {
    pub const fn opaque(r: u16, g: u16, b: u16) -> Rgba {
        Rgba { r, g, b, a: 0xffff }
    }

    /// 8-bit channels the way st widens them: shifted, not scaled.
    pub const fn from_rgb8(r: u8, g: u8, b: u8) -> Rgba {
        Rgba::opaque((r as u16) << 8, (g as u16) << 8, (b as u16) << 8)
    }

    pub const fn rgb8(self) -> [u8; 3] {
        [
            (self.r >> 8) as u8,
            (self.g >> 8) as u8,
            (self.b >> 8) as u8,
        ]
    }

    fn inverted(self) -> Rgba {
        Rgba {
            r: !self.r,
            g: !self.g,
            b: !self.b,
            a: self.a,
        }
    }

    fn halved(self) -> Rgba {
        Rgba {
            r: self.r / 2,
            g: self.g / 2,
            b: self.b / 2,
            a: self.a,
        }
    }
}

/// Palette entries 16–255, which have no names: the 6×6×6 color cube and
/// the gray ramp, as xterm. `None` for the named entries.
pub fn fixed(index: usize) -> Option<Rgba> {
    let level = |x: usize| {
        if x == 0 {
            0
        } else {
            0x3737 + 0x2828 * x as u16
        }
    };
    match index {
        16..232 => {
            let i = index - 16;
            Some(Rgba::opaque(
                level(i / 36 % 6),
                level(i / 6 % 6),
                level(i % 6),
            ))
        }
        232..256 => {
            let v = 0x0808 + 0x0a0a * (index - 232) as u16;
            Some(Rgba::opaque(v, v, v))
        }
        _ => None,
    }
}

/// Which styled fonts didn't come out as asked: text in them is drawn in
/// the `default_attr` color instead, so the attribute still shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BadFonts {
    pub italic: bool,
    pub bold: bool,
    pub bold_italic: bool,
}

/// What besides the cell decides its colors.
#[derive(Clone, Copy, Debug, Default)]
pub struct Look {
    /// DECSCNM.
    pub reverse_screen: bool,
    /// Blinking text is in its hidden phase.
    pub blink_hidden: bool,
    pub bad_fonts: BadFonts,
    pub default_attr: u16,
}

/// The foreground and background a cell with `attr`, `fg` and `bg` is
/// drawn in. `palette` has every entry `Color::Index` can name.
pub fn cell_colors(
    attr: Attr,
    fg: Color,
    bg: Color,
    palette: &[Rgba],
    look: &Look,
) -> (Rgba, Rgba) {
    let bold = attr.contains(Attr::BOLD);
    let italic = attr.contains(Attr::ITALIC);
    let faint = attr.contains(Attr::FAINT);
    let bad = &look.bad_fonts;
    let missing = if bold && italic {
        bad.bold_italic
    } else {
        (italic && bad.italic) || (bold && bad.bold)
    };
    let mut fg = if missing {
        Color::Index(look.default_attr)
    } else {
        fg
    };
    // Bold makes the 8 basic colors bright.
    if let Color::Index(i @ 0..=7) = fg
        && bold
        && !faint
    {
        fg = Color::Index(i + 8);
    }

    let rgba = |c: Color| match c {
        Color::Index(i) => palette[usize::from(i)],
        Color::Rgb(r, g, b) => Rgba::from_rgb8(r, g, b),
    };
    let (mut f, mut b) = (rgba(fg), rgba(bg));
    if look.reverse_screen {
        // The defaults trade places; everything else is inverted.
        f = if fg == Color::Index(DEFAULT_FG) {
            palette[usize::from(DEFAULT_BG)]
        } else {
            f.inverted()
        };
        b = if bg == Color::Index(DEFAULT_BG) {
            palette[usize::from(DEFAULT_FG)]
        } else {
            b.inverted()
        };
    }
    if faint && !bold {
        f = f.halved();
    }
    if attr.contains(Attr::REVERSE) {
        std::mem::swap(&mut f, &mut b);
    }
    if attr.contains(Attr::INVISIBLE) || (attr.contains(Attr::BLINK) && look.blink_hidden) {
        f = b;
    }
    (f, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::PALETTE_LEN;

    fn palette() -> Vec<Rgba> {
        (0..PALETTE_LEN)
            .map(|i| fixed(i).unwrap_or(Rgba::opaque(i as u16, 0, 0)))
            .collect()
    }

    fn red(i: u16) -> Rgba {
        Rgba::opaque(i, 0, 0)
    }

    const FG: Color = Color::Index(DEFAULT_FG);
    const BG: Color = Color::Index(DEFAULT_BG);

    #[test]
    fn fixed_entries_are_xterms() {
        assert_eq!(fixed(15), None);
        assert_eq!(fixed(16), Some(Rgba::opaque(0, 0, 0)));
        assert_eq!(fixed(196), Some(Rgba::opaque(0xffff, 0, 0)));
        assert_eq!(fixed(67), Some(Rgba::opaque(0x5f5f, 0x8787, 0xafaf)));
        assert_eq!(fixed(232), Some(Rgba::opaque(0x0808, 0x0808, 0x0808)));
        assert_eq!(fixed(255), Some(Rgba::opaque(0xeeee, 0xeeee, 0xeeee)));
        assert_eq!(fixed(256), None);
    }

    #[test]
    fn plain_and_truecolor() {
        let p = palette();
        let look = Look::default();
        assert_eq!(
            cell_colors(Attr::empty(), FG, BG, &p, &look),
            (red(258), red(259))
        );
        let (f, _) = cell_colors(Attr::empty(), Color::Rgb(0xff, 0x80, 1), BG, &p, &look);
        assert_eq!(f, Rgba::opaque(0xff00, 0x8000, 0x0100));
        assert_eq!(f.rgb8(), [0xff, 0x80, 1]);
    }

    #[test]
    fn bold_brightens_and_faint_dims() {
        let p = palette();
        let look = Look::default();
        let bold = cell_colors(Attr::BOLD, Color::Index(1), BG, &p, &look).0;
        assert_eq!(bold, red(9));
        // Bold and faint together cancel out.
        let both = cell_colors(Attr::BOLD | Attr::FAINT, Color::Index(1), BG, &p, &look).0;
        assert_eq!(both, red(1));
        let faint = cell_colors(Attr::FAINT, Color::Index(100), BG, &p, &look).0;
        assert_eq!(faint, Rgba::opaque(0x8787 / 2, 0x8787 / 2, 0));
    }

    #[test]
    fn reverse_video_and_hiding() {
        let p = palette();
        let look = Look::default();
        assert_eq!(
            cell_colors(Attr::REVERSE, FG, BG, &p, &look),
            (red(259), red(258))
        );
        assert_eq!(
            cell_colors(Attr::INVISIBLE, FG, BG, &p, &look),
            (red(259), red(259))
        );
        assert_eq!(cell_colors(Attr::BLINK, FG, BG, &p, &look).0, red(258));
        let hidden = Look {
            blink_hidden: true,
            ..look
        };
        assert_eq!(cell_colors(Attr::BLINK, FG, BG, &p, &hidden).0, red(259));
    }

    #[test]
    fn reverse_screen_swaps_defaults_and_inverts_the_rest() {
        let p = palette();
        let look = Look {
            reverse_screen: true,
            ..Look::default()
        };
        assert_eq!(
            cell_colors(Attr::empty(), FG, BG, &p, &look),
            (red(259), red(258))
        );
        let (f, b) = cell_colors(
            Attr::empty(),
            Color::Index(16),
            Color::Index(231),
            &p,
            &look,
        );
        assert_eq!(f, Rgba::opaque(0xffff, 0xffff, 0xffff));
        assert_eq!(b, Rgba::opaque(0, 0, 0));
    }

    #[test]
    fn missing_font_styles_show_as_a_color() {
        let p = palette();
        let look = Look {
            bad_fonts: BadFonts {
                italic: true,
                ..BadFonts::default()
            },
            default_attr: 11,
            ..Look::default()
        };
        assert_eq!(cell_colors(Attr::ITALIC, FG, BG, &p, &look).0, red(11));
        assert_eq!(cell_colors(Attr::BOLD, FG, BG, &p, &look).0, red(258));
        // Bold italic has its own font, which is fine here.
        assert_eq!(
            cell_colors(Attr::BOLD | Attr::ITALIC, FG, BG, &p, &look).0,
            red(258)
        );
    }
}
