//! The terminal fed byte streams, checked on the screen and on what it
//! sends out.

use super::*;

const DEFAULT_RGB: [u8; 3] = [0x11, 0x22, 0x33];

/// Records what the terminal does to the outside world.
struct Mock {
    tty: Vec<u8>,
    printed: Vec<u8>,
    bells: usize,
    title: Option<Option<String>>,
    icon_title: Option<String>,
    clipboard: Option<String>,
    palette: Vec<[u8; 3]>,
    color_resets: usize,
}

impl Mock {
    fn new() -> Mock {
        Mock {
            tty: Vec::new(),
            printed: Vec::new(),
            bells: 0,
            title: None,
            icon_title: None,
            clipboard: None,
            palette: vec![DEFAULT_RGB; PALETTE_LEN],
            color_resets: 0,
        }
    }

    fn tty(&mut self) -> String {
        String::from_utf8(std::mem::take(&mut self.tty)).unwrap()
    }
}

impl Host for Mock {
    fn tty_write(&mut self, bytes: &[u8]) {
        self.tty.extend_from_slice(bytes);
    }
    fn print(&mut self, bytes: &[u8]) {
        self.printed.extend_from_slice(bytes);
    }
    fn bell(&mut self) {
        self.bells += 1;
    }
    fn set_title(&mut self, title: Option<&str>) {
        self.title = Some(title.map(String::from));
    }
    fn set_icon_title(&mut self, title: &str) {
        self.icon_title = Some(title.into());
    }
    fn set_clipboard(&mut self, text: &str) {
        self.clipboard = Some(text.into());
    }
    /// Takes `#rrggbb` only.
    fn set_color(&mut self, index: usize, name: Option<&str>) -> bool {
        let rgb = match name {
            None => DEFAULT_RGB,
            Some(name) => {
                let Some(hex) = name.strip_prefix('#').filter(|h| h.len() == 6) else {
                    return false;
                };
                let byte = |i| u8::from_str_radix(&hex[i..i + 2], 16);
                match (byte(0), byte(2), byte(4)) {
                    (Ok(r), Ok(g), Ok(b)) => [r, g, b],
                    _ => return false,
                }
            }
        };
        self.palette[index] = rgb;
        true
    }
    fn color(&self, index: usize) -> [u8; 3] {
        self.palette[index]
    }
    fn reset_colors(&mut self) {
        self.color_resets += 1;
    }
}

fn new(cols: usize, rows: usize) -> (Term, Mock) {
    with_config(cols, rows, &Config::default())
}

fn with_config(cols: usize, rows: usize, config: &Config) -> (Term, Mock) {
    (Term::new(cols, rows, config), Mock::new())
}

fn feed(t: &mut Term, h: &mut Mock, s: &str) {
    t.feed(s.as_bytes(), h);
}

/// The screen as text, without trailing blanks or wide characters' second
/// halves.
fn screen(t: &Term) -> Vec<String> {
    (0..t.rows())
        .map(|y| {
            let s: String = t
                .row(y)
                .iter()
                .filter(|c| !c.attr.contains(Attr::WDUMMY))
                .map(|c| c.c)
                .collect();
            s.trim_end().to_string()
        })
        .collect()
}

/// The history as text, oldest first.
fn history(t: &Term) -> Vec<String> {
    t.hist
        .iter()
        .map(|row| {
            let s: String = row
                .iter()
                .filter(|c| !c.attr.contains(Attr::WDUMMY))
                .map(|c| c.c)
                .collect();
            s.trim_end().to_string()
        })
        .collect()
}

fn pos(t: &Term) -> (usize, usize) {
    (t.c.x, t.c.y)
}

#[test]
fn text_wraps_at_the_edge() {
    let (mut t, mut h) = new(10, 3);
    feed(&mut t, &mut h, "0123456789");
    // The last column is written; the cursor waits there to wrap.
    assert_eq!(pos(&t), (9, 0));
    feed(&mut t, &mut h, "ab");
    assert_eq!(screen(&t), ["0123456789", "ab", ""]);
    assert_eq!(pos(&t), (2, 1));
    assert!(t.row(0)[9].attr.contains(Attr::WRAP));
    assert!(!t.row(1)[9].attr.contains(Attr::WRAP));
}

#[test]
fn no_autowrap_overwrites_the_last_column() {
    let (mut t, mut h) = new(10, 3);
    feed(&mut t, &mut h, "\x1b[?7l0123456789XY");
    assert_eq!(screen(&t), ["012345678Y", "", ""]);
}

#[test]
fn controls() {
    let (mut t, mut h) = new(20, 4);
    feed(&mut t, &mut h, "a\tb\x08c\rX\nde");
    assert_eq!(screen(&t), ["X       c", " de", "", ""]);
    // LNM: LF goes to the first column too.
    feed(&mut t, &mut h, "\x1b[20h\nfg\x07");
    assert_eq!(screen(&t)[2], "fg");
    assert_eq!(h.bells, 1);
    // NUL, ENQ and DEL do nothing.
    feed(&mut t, &mut h, "\0\x05\x7fh");
    assert_eq!(screen(&t)[2], "fgh");
}

#[test]
fn controls_act_inside_sequences() {
    let (mut t, mut h) = new(10, 2);
    feed(&mut t, &mut h, "abc\x1b[1\rC");
    assert_eq!(pos(&t), (1, 0));
    // CAN cancels one; SUB too, leaving a `?`. (st only emptied it, so
    // the next character ended it.)
    feed(&mut t, &mut h, "\x1b[3\x18X\x1b[2\x1aY");
    assert_eq!(screen(&t)[0], "aXY");
}

#[test]
fn cursor_movement_is_clamped() {
    let (mut t, mut h) = new(10, 5);
    feed(&mut t, &mut h, "\x1b[2;3H");
    assert_eq!(pos(&t), (2, 1));
    feed(&mut t, &mut h, "\x1b[99A");
    assert_eq!(pos(&t), (2, 0));
    feed(&mut t, &mut h, "\x1b[3B\x1b[2C");
    assert_eq!(pos(&t), (4, 3));
    feed(&mut t, &mut h, "\x1b[D\x1b[E");
    assert_eq!(pos(&t), (0, 4));
    feed(&mut t, &mut h, "\x1b[99;99H");
    assert_eq!(pos(&t), (9, 4));
    feed(&mut t, &mut h, "\x1b[5G\x1b[2d");
    assert_eq!(pos(&t), (4, 1));
    feed(&mut t, &mut h, "\x1b[H");
    assert_eq!(pos(&t), (0, 0));
}

#[test]
fn origin_mode_counts_from_the_scroll_region() {
    let (mut t, mut h) = new(10, 6);
    feed(&mut t, &mut h, "\x1b[2;4r\x1b[?6h");
    assert_eq!(pos(&t), (0, 1));
    feed(&mut t, &mut h, "\x1b[2;3H");
    assert_eq!(pos(&t), (2, 2));
    // Can't leave the region.
    feed(&mut t, &mut h, "\x1b[9;1H");
    assert_eq!(pos(&t), (0, 3));
    // CPR is absolute, as st.
    feed(&mut t, &mut h, "\x1b[6n");
    assert_eq!(h.tty(), "\x1b[4;1R");
}

#[test]
fn save_and_restore_cursor() {
    let (mut t, mut h) = new(10, 4);
    feed(&mut t, &mut h, "\x1b[3;4H\x1b[1m\x1b7\x1b[H\x1b[0m\x1b8x");
    assert_eq!(pos(&t), (4, 2));
    assert!(t.row(2)[3].attr.contains(Attr::BOLD));
    feed(&mut t, &mut h, "\x1b[2;2H\x1b[s\x1b[H\x1b[u");
    assert_eq!(pos(&t), (1, 1));
}

#[test]
fn erase() {
    let fill = "abcde\r\nfghij\r\nklmno";
    let erased = |seq: &str| {
        let (mut t, mut h) = new(5, 3);
        feed(&mut t, &mut h, fill);
        feed(&mut t, &mut h, "\x1b[2;3H");
        feed(&mut t, &mut h, seq);
        screen(&t)
    };
    assert_eq!(erased("\x1b[J"), ["abcde", "fg", ""]);
    assert_eq!(erased("\x1b[1J"), ["", "   ij", "klmno"]);
    assert_eq!(erased("\x1b[2J"), ["", "", ""]);
    assert_eq!(erased("\x1b[K"), ["abcde", "fg", "klmno"]);
    assert_eq!(erased("\x1b[1K"), ["abcde", "   ij", "klmno"]);
    assert_eq!(erased("\x1b[2K"), ["abcde", "", "klmno"]);
    assert_eq!(erased("\x1b[2X"), ["abcde", "fg  j", "klmno"]);
}

#[test]
fn erase_uses_the_current_background() {
    let (mut t, mut h) = new(5, 2);
    feed(&mut t, &mut h, "\x1b[44m\x1b[2J");
    assert_eq!(t.row(1)[4].bg, Color::Index(4));
}

#[test]
fn insert_and_delete_characters() {
    let (mut t, mut h) = new(6, 1);
    feed(&mut t, &mut h, "abcdef\x1b[3G\x1b[2@");
    assert_eq!(screen(&t), ["ab  cd"]);
    feed(&mut t, &mut h, "\x1b[3P");
    assert_eq!(screen(&t), ["abd"]);
    // IRM pushes the rest along.
    feed(&mut t, &mut h, "\x1b[4hXY\x1b[4lZ");
    assert_eq!(screen(&t), ["abXYZ"]);
}

#[test]
fn scrolling_stays_in_the_region() {
    let (mut t, mut h) = new(5, 5);
    feed(&mut t, &mut h, "0\r\n1\r\n2\r\n3\r\n4");
    feed(&mut t, &mut h, "\x1b[2;4r\x1b[4;1H\nx");
    assert_eq!(screen(&t), ["0", "2", "3", "x", "4"]);
    // RI at the top of the region scrolls it down.
    feed(&mut t, &mut h, "\x1b[2;1H\x1bMy");
    assert_eq!(screen(&t), ["0", "y", "2", "3", "4"]);
    feed(&mut t, &mut h, "\x1b[2S");
    assert_eq!(screen(&t), ["0", "3", "", "", "4"]);
    feed(&mut t, &mut h, "\x1b[T");
    assert_eq!(screen(&t), ["0", "", "3", "", "4"]);
}

/// What a frontend has drawn of each view row: the cell, and whether it's
/// selected and underlined as a URL. Kept up to date the way `App::draw`
/// does it, by moving rows as told and drawing the dirty ones.
struct Drawn(Vec<Vec<(Cell, bool, bool)>>);

impl Drawn {
    fn row(t: &Term, y: usize) -> Vec<(Cell, bool, bool)> {
        (0..t.cols())
            .map(|x| (t.row(y)[x], t.selected(x, y), t.url_hovered(x, y)))
            .collect()
    }

    fn new(t: &mut Term) -> Drawn {
        let mut d = Drawn(Vec::new());
        t.redraw();
        d.sync(t);
        d
    }

    /// Draws what changed, then checks it's what drawing it all would be.
    fn sync(&mut self, t: &mut Term) {
        let rows = &mut self.0;
        rows.resize(t.rows(), Vec::new());
        // What a move leaves behind is junk until drawn over.
        let junk = Cell {
            c: '?',
            ..Cell::default()
        };
        let junk = vec![(junk, false, false); t.cols()];
        for s in t.take_scrolls() {
            let n = s.n.unsigned_abs();
            let band = &mut rows[s.top..=s.bot];
            if s.n > 0 {
                band.rotate_left(n);
                let len = band.len();
                band[len - n..].fill(junk.clone());
            } else {
                band.rotate_right(n);
                band[..n].fill(junk.clone());
            }
        }
        for (y, row) in rows.iter_mut().enumerate() {
            if t.take_dirty(y) {
                *row = Drawn::row(t, y);
            }
        }
        for (y, row) in rows.iter().enumerate() {
            assert_eq!(*row, Drawn::row(t, y), "row {y} isn't what's drawn");
        }
    }
}

#[test]
fn scrolling_moves_rows_instead_of_dirtying_them() {
    let (mut t, mut h) = new(5, 3);
    let mut d = Drawn::new(&mut t);
    feed(&mut t, &mut h, "a\r\nb\r\nc\n");
    assert_eq!(
        t.scrolls,
        [Scroll {
            top: 0,
            bot: 2,
            n: 1
        }]
    );
    // The row written on moved up a row, marked; the new one came in.
    assert_eq!(t.dirty, [true, true, true]);
    d.sync(&mut t);

    feed(&mut t, &mut h, "\n");
    assert_eq!(
        t.scrolls,
        [Scroll {
            top: 0,
            bot: 2,
            n: 1
        }]
    );
    assert_eq!(t.dirty, [false, false, true]);
    // More the same way adds up, until nothing drawn is left in view.
    feed(&mut t, &mut h, "\n");
    assert_eq!(
        t.scrolls,
        [Scroll {
            top: 0,
            bot: 2,
            n: 2
        }]
    );
    feed(&mut t, &mut h, "\n");
    assert_eq!(t.scrolls, []);
    assert_eq!(t.dirty, [true, true, true]);
    d.sync(&mut t);

    // A region scrolling down, and the view scrolling back.
    feed(&mut t, &mut h, "\x1b[1;2r\x1b[H\x1bM\x1b[r");
    assert_eq!(
        t.scrolls,
        [Scroll {
            top: 0,
            bot: 1,
            n: -1
        }]
    );
    d.sync(&mut t);
    t.scroll_view(1);
    assert_eq!(
        t.scrolls,
        [Scroll {
            top: 0,
            bot: 2,
            n: -1
        }]
    );
    d.sync(&mut t);
    t.redraw();
    assert_eq!(t.scrolls, []);
}

#[test]
fn scrolling_a_selection_draws_it_all_again() {
    let (mut t, mut h) = new(5, 3);
    feed(&mut t, &mut h, "\x1b[?1049ha\r\nb\r\nc");
    let mut d = Drawn::new(&mut t);
    t.selection_start(0, 1, Snap::Line);
    d.sync(&mut t);
    // Selections are kept by line number, which on the alternate screen
    // doesn't go along with the text.
    feed(&mut t, &mut h, "\x1b[S");
    assert_eq!(t.scrolls, []);
    d.sync(&mut t);

    // On the main screen, one dropped from history with its line is
    // cleared off where its lines went.
    let config = Config {
        scrollback_lines: 1,
        ..Config::default()
    };
    let (mut t, mut h) = with_config(5, 3, &config);
    feed(&mut t, &mut h, "a\r\nb\r\nc");
    let mut d = Drawn::new(&mut t);
    t.selection_start(0, 0, Snap::None);
    t.selection_extend(0, 2, SelectionKind::Regular, false);
    t.selection_extend(0, 2, SelectionKind::Regular, true);
    assert!(t.sel_on_screen());
    d.sync(&mut t);
    feed(&mut t, &mut h, "\n");
    d.sync(&mut t);
    feed(&mut t, &mut h, "\n");
    assert!(!t.sel_on_screen());
    d.sync(&mut t);
}

#[test]
fn scroll_follow_tracks_what_moved() {
    let up = Scroll {
        top: 1,
        bot: 4,
        n: 2,
    };
    assert_eq!([0, 1, 3, 4, 5].map(|y| up.follow(y)), [0, 1, 1, 2, 5]);
    let down = Scroll {
        top: 1,
        bot: 4,
        n: -2,
    };
    assert_eq!([0, 1, 2, 3, 5].map(|y| down.follow(y)), [0, 3, 4, 3, 5]);
}

/// Whatever the screen does, moving what's drawn and drawing the dirty
/// rows comes out the same as drawing everything: with history, with a
/// short one that drops lines a selection may be on, and with none.
#[test]
fn moved_and_dirty_rows_add_up_to_the_screen() {
    for scrollback_lines in [1000, 3, 0] {
        let config = Config {
            scrollback_lines,
            ..Config::default()
        };
        moved_and_dirty_rows_add_up(&config);
    }
}

fn moved_and_dirty_rows_add_up(config: &Config) {
    let (mut t, mut h) = with_config(12, 6, config);
    let mut d = Drawn::new(&mut t);
    let ops = [
        "line\r\n",
        "\x1b[31mred\x1b[m\r\n",
        "\x1b[2;5r",
        "\x1b[r",
        "\x1b[3;1H\x1b[2L",
        "\x1b[2;1H\x1b[M",
        "\x1b[2S",
        "\x1b[T",
        "\x1bM",
        "\x1b[6;1H\n\n",
        "\x1b[?1049h",
        "\x1b[?1049l",
        "\x1b[1;4r\x1b[4;1H\nx\x1b[r",
        "wide 世界\r\n",
        "\x1b[2J",
    ];
    // A fixed pseudo-random walk through them, the view and a selection.
    let mut seed = 0x2545_f491_u32;
    for step in 0..2000 {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let r = seed as usize;
        match r % 20 {
            0 => t.scroll_view((r / 20 % 5) as i64 - 2),
            1 => t.selection_start(r / 20 % 12, r / 240 % 6, Snap::None),
            2 => t.selection_extend(r / 20 % 12, r / 240 % 6, SelectionKind::Regular, false),
            3 => t.selection_clear(),
            _ => feed(&mut t, &mut h, ops[r % ops.len()]),
        }
        if step % 3 == 0 {
            d.sync(&mut t);
        }
    }
    d.sync(&mut t);
}

#[test]
fn insert_and_delete_lines() {
    let (mut t, mut h) = new(5, 4);
    feed(&mut t, &mut h, "0\r\n1\r\n2\r\n3\x1b[2;1H\x1b[L");
    assert_eq!(screen(&t), ["0", "", "1", "2"]);
    feed(&mut t, &mut h, "\x1b[2M");
    assert_eq!(screen(&t), ["0", "2", "", ""]);
}

#[test]
fn tabs() {
    let (mut t, mut h) = new(30, 1);
    feed(&mut t, &mut h, "\t");
    assert_eq!(pos(&t), (8, 0));
    feed(&mut t, &mut h, "\x1b[2I");
    assert_eq!(pos(&t), (24, 0));
    feed(&mut t, &mut h, "\x1b[Z");
    assert_eq!(pos(&t), (16, 0));
    // A new stop at 20, then the one at 24 cleared.
    feed(&mut t, &mut h, "\x1b[21G\x1bH\x1b[25G\x1b[g\x1b[17G\t");
    assert_eq!(pos(&t), (20, 0));
    feed(&mut t, &mut h, "\t");
    assert_eq!(pos(&t), (29, 0));
    feed(&mut t, &mut h, "\x1b[3g\x1b[H\t");
    assert_eq!(pos(&t), (29, 0));
}

#[test]
fn sgr() {
    let (mut t, mut h) = new(10, 1);
    feed(
        &mut t,
        &mut h,
        "\x1b[1;4;31mA\x1b[22;39mB\x1b[0;95;102mC\x1b[38;5;200;48;2;1;2;3mD\x1b[38:2:10:20:30mE\x1b[mF",
    );
    let row = t.row(0);
    assert_eq!(row[0].attr, Attr::BOLD | Attr::UNDERLINE);
    assert_eq!(row[0].fg, Color::Index(1));
    assert_eq!(row[1].attr, Attr::UNDERLINE);
    assert_eq!(row[1].fg, Color::Index(DEFAULT_FG));
    assert_eq!((row[2].fg, row[2].bg), (Color::Index(13), Color::Index(10)));
    assert_eq!(row[3].fg, Color::Index(200));
    assert_eq!(row[3].bg, Color::Rgb(1, 2, 3));
    assert_eq!(row[4].fg, Color::Rgb(10, 20, 30));
    assert_eq!(
        row[5],
        Cell {
            c: 'F',
            ..Cell::default()
        }
    );
}

#[test]
fn bad_sgr_colors_are_ignored() {
    let (mut t, mut h) = new(10, 1);
    feed(
        &mut t,
        &mut h,
        "\x1b[31;38;5;300mA\x1b[0;31;38;2;1;2mB\x1b[0;58;5;3;1mC",
    );
    let row = t.row(0);
    assert_eq!(row[0].fg, Color::Index(1));
    // As st, a short 38;2 isn't skipped: its 2;1;2 are read as SGRs.
    assert_eq!(
        (row[1].fg, row[1].attr),
        (Color::Index(1), Attr::FAINT | Attr::BOLD)
    );
    // 58's color is skipped, and what follows it still applies.
    assert_eq!(row[2].attr, Attr::BOLD);
}

#[test]
fn wide_characters() {
    let (mut t, mut h) = new(6, 2);
    feed(&mut t, &mut h, "漢字");
    assert_eq!(pos(&t), (4, 0));
    let row = t.row(0);
    assert_eq!((row[0].c, row[0].attr), ('漢', Attr::WIDE));
    assert_eq!((row[1].c, row[1].attr), ('\0', Attr::WDUMMY));
    // Writing over either half blanks the other.
    feed(&mut t, &mut h, "\x1b[1;2Hx\x1b[1;3Hy");
    assert_eq!(screen(&t)[0], " xy");
    assert_eq!(t.row(0)[3].c, ' ');
    // One that doesn't fit wraps whole.
    feed(&mut t, &mut h, "\x1b[1;6H漢");
    assert_eq!(screen(&t), [" xy", "漢"]);
    // Overwriting an attributed wide char at x+1 clears its dummy at x+2.
    feed(&mut t, &mut h, "\x1b[2J\x1b[H \x1b[1m漢\x1b[0m\x1b[H字");
    assert_eq!((t.row(0)[2].c, t.row(0)[2].attr), (' ', Attr::empty()));
    // Erasing either half of a wide char clears the other half too.
    feed(
        &mut t,
        &mut h,
        "\x1b[2J\x1b[H漢字\x1b[1;2H\x1b[1X\x1b[1;3H\x1b[1X",
    );
    assert_eq!(t.row(0)[0].attr, Attr::empty());
    assert_eq!(t.row(0)[3].attr, Attr::empty());
    assert_eq!(t.row(0)[0].c, ' ');
    assert_eq!(t.row(0)[3].c, ' ');
}

#[test]
fn cursor_is_drawn_on_a_wide_characters_first_half() {
    let (mut t, mut h) = new(6, 1);
    feed(&mut t, &mut h, "漢\x1b[D");
    assert_eq!(pos(&t), (1, 0));
    assert_eq!(t.cursor(), (0, 0));
}

#[test]
fn utf8_split_across_reads() {
    let (mut t, mut h) = new(10, 1);
    let bytes = "a漢b".as_bytes();
    t.feed(&bytes[..2], &mut h);
    t.feed(&bytes[2..3], &mut h);
    assert_eq!(screen(&t)[0], "a");
    t.feed(&bytes[3..], &mut h);
    assert_eq!(screen(&t)[0], "a漢b");
    t.feed(b"\xffc", &mut h);
    assert_eq!(screen(&t)[0], "a漢b\u{fffd}c");
}

#[test]
fn eight_bit_mode() {
    let (mut t, mut h) = new(10, 2);
    // ESC % @ leaves UTF-8: bytes are Latin-1, and C1 controls work.
    t.feed(b"\x1b%@\xe9\x85x", &mut h);
    assert_eq!(screen(&t), ["é", "x"]);
    // In UTF-8 mode they're ignored.
    feed(&mut t, &mut h, "\x1b%G\u{85}y");
    assert_eq!(screen(&t), ["é", "xy"]);
}

#[test]
fn dec_graphics_charset() {
    let (mut t, mut h) = new(10, 1);
    feed(&mut t, &mut h, "\x1b(0qx\x1b(Bq");
    assert_eq!(screen(&t)[0], "─│q");
    // G1 through SO.
    feed(&mut t, &mut h, "\x1b)0\x0el\x0fl");
    assert_eq!(screen(&t)[0], "─│q┌l");
}

#[test]
fn rep_repeats_the_last_character() {
    let (mut t, mut h) = new(10, 1);
    feed(&mut t, &mut h, "a\x1b[3b");
    assert_eq!(screen(&t)[0], "aaaa");
    // Not after a control.
    feed(&mut t, &mut h, "\r\x1b[3b");
    assert_eq!(screen(&t)[0], "aaaa");
}

#[test]
fn alt_screen() {
    let (mut t, mut h) = new(10, 3);
    feed(&mut t, &mut h, "main\x1b[?1049h");
    assert_eq!(screen(&t), ["", "", ""]);
    assert_eq!(pos(&t), (4, 0));
    feed(&mut t, &mut h, "\x1b[2;1Halt");
    feed(&mut t, &mut h, "\x1b[?1049l");
    assert_eq!(screen(&t), ["main", "", ""]);
    assert_eq!(pos(&t), (4, 0));
    // And it's cleared for next time.
    feed(&mut t, &mut h, "\x1b[?1049h");
    assert_eq!(screen(&t), ["", "", ""]);
}

#[test]
fn alt_screen_can_be_disallowed() {
    let config = Config {
        allow_alt_screen: false,
        ..Config::default()
    };
    let (mut t, mut h) = with_config(10, 2, &config);
    feed(&mut t, &mut h, "main\x1b[?1049hmore");
    assert_eq!(screen(&t), ["mainmore", ""]);
}

#[test]
fn replies() {
    let (mut t, mut h) = new(10, 3);
    feed(&mut t, &mut h, "\x1b[c");
    assert_eq!(h.tty(), "\x1b[?62;4c");
    feed(&mut t, &mut h, "\x1bZ");
    assert_eq!(h.tty(), "\x1b[?62;4c");
    feed(&mut t, &mut h, "\x1b[1c\x1b[5n");
    assert_eq!(h.tty(), "\x1b[0n");
    feed(&mut t, &mut h, "ab\x1b[6n");
    assert_eq!(h.tty(), "\x1b[1;3R");
}

#[test]
fn send_in_crlf_and_echo_modes() {
    let (mut t, mut h) = new(10, 2);
    t.send(b"a\rb", true, &mut h);
    assert_eq!(h.tty(), "a\rb");
    feed(&mut t, &mut h, "\x1b[20h");
    t.send(b"\ra\r\rb\r", true, &mut h);
    assert_eq!(h.tty(), "\r\na\r\n\r\nb\r\n");
    assert_eq!(screen(&t), ["", ""]);
    // SRM off: local echo, controls shown.
    feed(&mut t, &mut h, "\x1b[20l\x1b[12l");
    t.send(b"hi\x01\x1b", true, &mut h);
    assert_eq!(screen(&t)[0], "hi^A^[");
    t.send(b"x", false, &mut h);
    assert_eq!(screen(&t)[0], "hi^A^[");
}

#[test]
fn titles() {
    let (mut t, mut h) = new(10, 1);
    feed(&mut t, &mut h, "\x1b]0;vim; main.rs\x07");
    assert_eq!(h.title, Some(Some("vim; main.rs".into())));
    assert_eq!(h.icon_title.as_deref(), Some("vim; main.rs"));
    feed(&mut t, &mut h, "\x1b]2;two\x1b\\");
    assert_eq!(h.title, Some(Some("two".into())));
    feed(&mut t, &mut h, "\x1b]1;icon\x07");
    assert_eq!(h.icon_title.as_deref(), Some("icon"));
    assert_eq!(h.title, Some(Some("two".into())));
    feed(&mut t, &mut h, "\x1bkold\x1b\\");
    assert_eq!(h.title, Some(Some("old".into())));
    // Nothing leaks onto the screen.
    assert_eq!(screen(&t), [""]);
}

#[test]
fn unterminated_string_takes_everything() {
    let (mut t, mut h) = new(10, 1);
    feed(&mut t, &mut h, "\x1b]2;a\r\nb");
    assert_eq!(h.title, None);
    feed(&mut t, &mut h, "c\x07");
    assert_eq!(h.title, Some(Some("a\r\nbc".into())));
    // DCS, APC and PM are swallowed.
    feed(
        &mut t,
        &mut h,
        "\x1bPq#0;2;0;0;0\x1b\\\x1b_x\x1b\\\x1b^y\x1b\\z",
    );
    assert_eq!(screen(&t), ["z"]);
}

#[test]
fn clipboard_needs_window_ops() {
    let (mut t, mut h) = new(10, 1);
    feed(&mut t, &mut h, "\x1b]52;c;aGVsbG8=\x07");
    assert_eq!(h.clipboard, None);

    let config = Config {
        allow_window_ops: true,
        ..Config::default()
    };
    let (mut t, mut h) = with_config(10, 1, &config);
    feed(&mut t, &mut h, "\x1b]52;c;aGVsbG8=\x07");
    assert_eq!(h.clipboard.as_deref(), Some("hello"));
    // Padding is optional and junk is skipped, as st.
    feed(&mut t, &mut h, "\x1b]52;c;aGV\nsbG8\x07");
    assert_eq!(h.clipboard.as_deref(), Some("hello"));
}

#[test]
fn colors() {
    let (mut t, mut h) = new(10, 1);
    feed(&mut t, &mut h, "\x1b]4;1;#cd0000\x07");
    assert_eq!(h.palette[1], [0xcd, 0, 0]);
    feed(&mut t, &mut h, "\x1b]4;1;?\x07");
    assert_eq!(h.tty(), "\x1b]4;1;rgb:cdcd/0000/0000\x07");
    feed(&mut t, &mut h, "\x1b]11;#000080\x07\x1b]11;?\x07");
    assert_eq!(h.palette[DEFAULT_BG as usize], [0, 0, 0x80]);
    assert_eq!(h.tty(), "\x1b]11;rgb:0000/0000/8080\x07");
    feed(&mut t, &mut h, "\x1b]111\x07\x1b]104;1\x07");
    assert_eq!(h.palette[DEFAULT_BG as usize], DEFAULT_RGB);
    assert_eq!(h.palette[1], DEFAULT_RGB);
    t.take_dirty(0);
    feed(&mut t, &mut h, "\x1b]104\x07");
    assert_eq!(h.color_resets, 1);
    assert!(t.take_dirty(0), "OSC 104 must redraw");
    // Bad names and indexes change nothing (including non-numeric index).
    feed(
        &mut t,
        &mut h,
        "\x1b]4;2;nonsense\x07\x1b]4;999;#ffffff\x07\x1b]4;bogus;#ffffff\x07\x1b]104;999\x07",
    );
    assert_eq!(h.palette[0], DEFAULT_RGB);
    assert_eq!(h.palette[2], DEFAULT_RGB);
    assert_eq!(h.color_resets, 1);
}

#[test]
fn modes() {
    let (mut t, mut h) = new(10, 1);
    feed(
        &mut t,
        &mut h,
        "\x1b[?1h\x1b[?25l\x1b[?2004h\x1b=\x1b[?1004h",
    );
    let m = WinMode::APP_CURSOR
        | WinMode::HIDE_CURSOR
        | WinMode::BRACKETED_PASTE
        | WinMode::APP_KEYPAD
        | WinMode::FOCUS;
    assert_eq!(t.win_mode(), m);
    feed(&mut t, &mut h, "\x1b>\x1b[?1;1004l\x1b[?25h");
    assert_eq!(t.win_mode(), WinMode::BRACKETED_PASTE);
}

#[test]
fn one_mouse_mode_at_a_time() {
    let (mut t, mut h) = new(10, 1);
    feed(&mut t, &mut h, "\x1b[?1000h\x1b[?1006h\x1b[?1003h");
    assert_eq!(t.win_mode(), WinMode::MOUSE_MANY | WinMode::MOUSE_SGR);
    feed(&mut t, &mut h, "\x1b[?1003l");
    assert_eq!(t.win_mode(), WinMode::MOUSE_SGR);
}

#[test]
fn reverse_video_redraws() {
    let (mut t, mut h) = new(10, 2);
    t.take_dirty(0);
    t.take_dirty(1);
    feed(&mut t, &mut h, "\x1b[?5h");
    assert!(t.win_mode().contains(WinMode::REVERSE));
    assert!(t.take_dirty(0) && t.take_dirty(1));
}

#[test]
fn cursor_shape() {
    let (mut t, mut h) = new(10, 1);
    assert_eq!(t.cursor_shape(), CursorShape::Block);
    feed(&mut t, &mut h, "\x1b[6 q");
    assert_eq!(t.cursor_shape(), CursorShape::Bar);
    feed(&mut t, &mut h, "\x1b[3 q");
    assert_eq!(t.cursor_shape(), CursorShape::Underline);
    feed(&mut t, &mut h, "\x1b[9 q");
    assert_eq!(t.cursor_shape(), CursorShape::Underline);
    feed(&mut t, &mut h, "\x1b[ q");
    assert_eq!(t.cursor_shape(), CursorShape::Block);
}

#[test]
fn full_reset() {
    let (mut t, mut h) = new(10, 2);
    feed(
        &mut t,
        &mut h,
        "\x1b[?1h\x1b[?25l\x1b[?2004h\x1b[1;31mtext\x1b[4h\x1bc",
    );
    assert_eq!(screen(&t), ["", ""]);
    assert_eq!(pos(&t), (0, 0));
    assert_eq!(h.title, Some(None));
    assert_eq!(h.color_resets, 1);
    // As st: RIS leaves the cursor keys mode alone.
    assert_eq!(t.win_mode(), WinMode::APP_CURSOR);
    feed(&mut t, &mut h, "ab");
    assert_eq!(
        t.row(0)[0],
        Cell {
            c: 'a',
            ..Cell::default()
        }
    );
    assert_eq!(screen(&t), ["ab", ""]);
}

#[test]
fn decaln() {
    let (mut t, mut h) = new(3, 2);
    feed(&mut t, &mut h, "\x1b#8");
    assert_eq!(screen(&t), ["EEE", "EEE"]);
}

#[test]
fn printer() {
    let (mut t, mut h) = new(10, 3);
    feed(&mut t, &mut h, "\x1b[5ia漢\x1b[4ib");
    assert_eq!(h.printed, "a漢\x1b[4i".as_bytes());
    h.printed.clear();
    feed(&mut t, &mut h, "\r\n  x\x1b[i");
    assert_eq!(String::from_utf8_lossy(&h.printed), "a漢b\n  x\n\n");
    h.printed.clear();
    feed(&mut t, &mut h, "\x1b[1i");
    assert_eq!(String::from_utf8_lossy(&h.printed), "  x\n");
    h.printed.clear();
    t.toggle_printer();
    feed(&mut t, &mut h, "y");
    assert_eq!(h.printed, b"y");
}

#[test]
fn resize_keeps_the_cursor_line() {
    let (mut t, mut h) = new(10, 5);
    feed(&mut t, &mut h, "0\r\n1\r\n2\r\n3\r\n4");
    t.resize(10, 3);
    assert_eq!(screen(&t), ["2", "3", "4"]);
    assert_eq!(pos(&t), (1, 2));
    t.resize(4, 4);
    assert_eq!(screen(&t), ["2", "3", "4", ""]);
    feed(&mut t, &mut h, "\x1b[4;1Habcdefg");
    assert_eq!(screen(&t), ["3", "4", "abcd", "efg"]);
}

#[test]
fn resize_carries_tab_stops_on() {
    let (mut t, mut h) = new(20, 1);
    t.resize(30, 1);
    feed(&mut t, &mut h, "\t\t\t");
    assert_eq!(pos(&t), (24, 0));
}

#[test]
fn resize_rewraps_the_main_screen() {
    let (mut t, mut h) = new(4, 3);
    feed(&mut t, &mut h, "abcd\r\n");
    t.resize(2, 3);
    assert_eq!(screen(&t), ["ab", "cd", ""]);
    assert_eq!(pos(&t), (0, 2));
    t.resize(4, 3);
    assert_eq!(screen(&t), ["abcd", "", ""]);
    assert_eq!(pos(&t), (0, 1));
}

#[test]
fn resize_cuts_the_cursor_line_rather_than_rewrapping_it() {
    let (mut t, mut h) = new(4, 2);
    feed(&mut t, &mut h, "abcdef");
    t.resize(2, 2);
    assert_eq!(screen(&t), ["ab", "ef"]);
    assert_eq!(pos(&t), (1, 1));
    // Waiting to wrap at the edge, and wider: it goes on after its cell.
    let (mut t, mut h) = new(4, 2);
    feed(&mut t, &mut h, "abcd");
    t.resize(6, 2);
    assert_eq!(pos(&t), (4, 0));
    feed(&mut t, &mut h, "e");
    assert_eq!(screen(&t), ["abcde", ""]);
    assert!(!t.row(0)[3].attr.contains(Attr::WRAP));
}

/// What bash does on SIGWINCH: back to the first row of what it drew at
/// the old width, clearing, then the prompt and line again.
#[test]
fn a_shell_redrawing_its_line_after_resizes_leaves_the_lines_above_alone() {
    let prompt = "$ echo one two thr";
    let (mut t, mut h) = new(20, 4);
    feed(&mut t, &mut h, &format!("out\r\n{prompt}"));
    t.resize(8, 4);
    feed(&mut t, &mut h, &format!("\r\x1b[K{prompt}"));
    assert_eq!(screen(&t), ["out", "$ echo o", "ne two t", "hr"]);
    t.resize(20, 4);
    feed(
        &mut t,
        &mut h,
        &format!("\r\x1b[K\x1b[A\x1b[K\x1b[A\x1b[K\r{prompt}"),
    );
    assert_eq!(history(&t), Vec::<String>::new());
    assert_eq!(screen(&t), ["out", prompt, "", ""]);
    assert_eq!(pos(&t), (prompt.len(), 1));
}

#[test]
fn one_row_scrolls_into_history() {
    let (mut t, mut h) = new(5, 1);
    feed(&mut t, &mut h, "a\r\nb");
    assert_eq!(history(&t), ["a"]);
    assert_eq!(screen(&t), ["b"]);
}

#[test]
fn resize_cuts_the_alt_screen() {
    let (mut t, mut h) = new(4, 2);
    feed(&mut t, &mut h, "\x1b[?1049habcd");
    t.resize(2, 2);
    t.resize(4, 2);
    assert_eq!(screen(&t), ["ab", ""]);
}

#[test]
fn reflow_rejoins_lines_from_history() {
    let (mut t, mut h) = new(4, 2);
    feed(&mut t, &mut h, "abcdefgh\r\nxy");
    assert_eq!(history(&t), ["abcd"]);
    assert_eq!(screen(&t), ["efgh", "xy"]);
    t.resize(8, 2);
    assert_eq!(history(&t), Vec::<String>::new());
    assert_eq!(screen(&t), ["abcdefgh", "xy"]);
    assert_eq!(pos(&t), (2, 1));
    // Narrower again: what doesn't fit above the cursor goes to history.
    t.resize(3, 2);
    assert_eq!(history(&t), ["abc", "def"]);
    assert_eq!(screen(&t), ["gh", "xy"]);
    assert_eq!(pos(&t), (2, 1));
    assert!(t.row(0)[2].attr.is_empty());
    assert!(t.hist[1][2].attr.contains(Attr::WRAP));
}

#[test]
fn reflow_keeps_colored_blanks_and_wide_characters() {
    let (mut t, mut h) = new(6, 4);
    // A red bar, and a wide character that won't fit at the new width's
    // edge.
    feed(&mut t, &mut h, "\x1b[41m   \x1b[m\r\nab\u{4e00}c\r\n");
    t.resize(3, 4);
    assert_eq!(screen(&t), ["", "ab", "\u{4e00}c", ""]);
    assert_eq!(pos(&t), (0, 3));
    let red = Color::Index(1);
    assert!(t.row(0).iter().all(|c| c.bg == red));
    // The gap the wide character left isn't a wrap, as st prints it.
    assert!(!t.row(1)[2].attr.contains(Attr::WRAP));
    assert!(t.row(2)[0].attr.contains(Attr::WIDE));
    assert!(t.row(2)[1].attr.contains(Attr::WDUMMY));
}

#[test]
fn lines_scrolled_off_the_top_go_into_history() {
    let (mut t, mut h) = new(5, 2);
    feed(&mut t, &mut h, "1\r\n2\r\n3\r\n4");
    assert_eq!(history(&t), ["1", "2"]);
    assert_eq!(screen(&t), ["3", "4"]);
    // The view scrolls back as far as there's history.
    t.scroll_view(5);
    assert!(t.scrolled());
    assert_eq!(screen(&t), ["1", "2"]);
    t.scroll_view(-1);
    assert_eq!(screen(&t), ["2", "3"]);
    // Output while scrolled back leaves the view on the same lines.
    feed(&mut t, &mut h, "\r\n5");
    assert_eq!(screen(&t), ["2", "3"]);
    t.scroll_view(i64::MIN);
    assert!(!t.scrolled());
    assert_eq!(screen(&t), ["4", "5"]);
}

#[test]
fn history_is_capped() {
    let config = Config {
        scrollback_lines: 2,
        ..Config::default()
    };
    let (mut t, mut h) = with_config(5, 1, &config);
    feed(&mut t, &mut h, "1\r\n2\r\n3\r\n4");
    assert_eq!(history(&t), ["2", "3"]);
    let config = Config {
        scrollback_lines: 0,
        ..Config::default()
    };
    let (mut t, mut h) = with_config(5, 1, &config);
    feed(&mut t, &mut h, "1\r\n2");
    assert_eq!(history(&t), Vec::<String>::new());
}

#[test]
fn only_lines_leaving_the_top_of_the_main_screen_are_kept() {
    let (mut t, mut h) = new(5, 3);
    // A region from the top, with a status line under it, as apt draws.
    feed(&mut t, &mut h, "\x1b[3;1Hst\x1b[1;2r\x1b[Ha\r\nb\r\nc");
    assert_eq!(history(&t), ["a"]);
    assert_eq!(screen(&t), ["b", "c", "st"]);
    // A region lower down, DL and SU just lose lines.
    feed(&mut t, &mut h, "\x1b[2;3r\x1b[3;1H\n\x1b[H\x1b[M\x1b[S");
    assert_eq!(history(&t), ["a"]);
    // And the alternate screen has no history, nor a view into it.
    feed(&mut t, &mut h, "\x1b[r\x1b[?1049h\x1b[3;1H\n\n");
    assert_eq!(history(&t), ["a"]);
    t.scroll_view(1);
    assert!(!t.scrolled());
}

#[test]
fn entering_the_alt_screen_ends_scrolling_back() {
    let (mut t, mut h) = new(5, 1);
    feed(&mut t, &mut h, "1\r\n2");
    t.scroll_view(1);
    feed(&mut t, &mut h, "\x1b[?1049h");
    assert!(!t.scrolled());
}

#[test]
fn select_across_lines() {
    let (mut t, mut h) = new(12, 3);
    feed(&mut t, &mut h, "hello world\r\nsecond");
    t.selection_start(6, 0, Snap::None);
    // A click alone selects nothing.
    assert!(!t.selected(6, 0));
    t.selection_extend(2, 1, SelectionKind::Regular, false);
    t.selection_extend(2, 1, SelectionKind::Regular, true);
    assert_eq!(t.selection_text().as_deref(), Some("world\nsec"));
    assert!(t.selected(11, 0) && t.selected(0, 1) && t.selected(2, 1));
    assert!(!t.selected(5, 0) && !t.selected(3, 1));
}

#[test]
fn select_past_the_end_takes_the_line_break() {
    let (mut t, mut h) = new(12, 3);
    feed(&mut t, &mut h, "one\r\ntwo");
    t.selection_start(0, 0, Snap::None);
    t.selection_extend(10, 0, SelectionKind::Regular, false);
    assert_eq!(t.selection_text().as_deref(), Some("one\n"));
}

#[test]
fn click_without_drag_clears() {
    let (mut t, mut h) = new(12, 3);
    feed(&mut t, &mut h, "hello");
    t.selection_start(0, 0, Snap::None);
    t.selection_extend(3, 0, SelectionKind::Regular, true);
    assert_eq!(t.selection_text(), None);
}

#[test]
fn selection_joins_wrapped_lines() {
    let (mut t, mut h) = new(5, 3);
    feed(&mut t, &mut h, "abcdefgh");
    t.selection_start(0, 0, Snap::None);
    t.selection_extend(4, 1, SelectionKind::Regular, false);
    assert_eq!(t.selection_text().as_deref(), Some("abcdefgh\n"));
    // A triple click takes the whole wrapped line from either row.
    t.selection_start(1, 1, Snap::Line);
    assert_eq!(t.selection_text().as_deref(), Some("abcdefgh\n"));
}

#[test]
fn double_click_selects_a_word() {
    let (mut t, mut h) = new(12, 2);
    feed(&mut t, &mut h, "foo bar  baz");
    t.selection_start(5, 0, Snap::Word);
    assert_eq!(t.selection_text().as_deref(), Some("bar"));
    // Runs of the same delimiter are a word too.
    t.selection_start(7, 0, Snap::Word);
    assert_eq!(t.selection_text().as_deref(), Some(""));
    assert!(t.selected(7, 0) && t.selected(8, 0) && !t.selected(6, 0));
}

#[test]
fn word_snap_follows_wrapped_lines() {
    let (mut t, mut h) = new(5, 2);
    feed(&mut t, &mut h, "ab cdefg h");
    t.selection_start(4, 0, Snap::Word);
    assert_eq!(t.selection_text().as_deref(), Some("cdefg"));
}

#[test]
fn rectangular_selection() {
    let (mut t, mut h) = new(6, 3);
    feed(&mut t, &mut h, "abcd\r\nefgh\r\nijkl");
    t.selection_start(1, 0, Snap::None);
    t.selection_extend(2, 2, SelectionKind::Rectangular, false);
    t.selection_extend(2, 2, SelectionKind::Rectangular, true);
    assert_eq!(t.selection_text().as_deref(), Some("bc\nfg\njk"));
    assert!(t.selected(1, 1) && !t.selected(3, 1) && !t.selected(0, 2));
}

#[test]
fn selection_scrolls_with_the_text() {
    let (mut t, mut h) = new(5, 3);
    feed(&mut t, &mut h, "a\r\nbc\r\nd");
    t.selection_start(0, 1, Snap::None);
    t.selection_extend(1, 1, SelectionKind::Regular, false);
    t.selection_extend(1, 1, SelectionKind::Regular, true);
    feed(&mut t, &mut h, "\n");
    assert_eq!(t.selection_text().as_deref(), Some("bc"));
    assert!(t.selected(0, 0));
    // Scrolled into history, it's still there.
    feed(&mut t, &mut h, "\n");
    assert_eq!(t.selection_text().as_deref(), Some("bc"));
    assert!(!t.selected(0, 0));
    t.scroll_view(1);
    assert!(t.selected(0, 0) && t.selected(1, 0));
}

#[test]
fn selection_goes_when_history_drops_it() {
    let config = Config {
        scrollback_lines: 1,
        ..Config::default()
    };
    let (mut t, mut h) = with_config(5, 2, &config);
    feed(&mut t, &mut h, "ab");
    t.selection_start(0, 0, Snap::Word);
    feed(&mut t, &mut h, "\n\n");
    assert_eq!(history(&t), ["ab"]);
    assert_eq!(t.selection_text().as_deref(), Some("ab"));
    feed(&mut t, &mut h, "\n");
    assert_eq!(t.selection_text(), None);
}

#[test]
fn selection_spans_history_and_screen() {
    let (mut t, mut h) = new(5, 2);
    feed(&mut t, &mut h, "1\r\n2\r\n3\r\n4");
    // Start on the screen, scroll back, and drag up into history.
    t.selection_start(0, 1, Snap::None);
    t.scroll_view(2);
    t.selection_extend(0, 0, SelectionKind::Regular, false);
    t.selection_extend(0, 0, SelectionKind::Regular, true);
    assert_eq!(t.selection_text().as_deref(), Some("1\n2\n3\n4"));
    // A triple click in history follows its wrapped line onto the screen.
    let (mut t, mut h) = new(3, 2);
    feed(&mut t, &mut h, "x\r\nabcdef");
    t.scroll_view(1);
    t.selection_start(0, 1, Snap::Line);
    assert_eq!(t.selection_text().as_deref(), Some("abcdef"));
}

#[test]
fn writing_over_the_selection_clears_it() {
    let (mut t, mut h) = new(5, 2);
    feed(&mut t, &mut h, "abc");
    t.selection_start(0, 0, Snap::Word);
    assert!(t.selected(1, 0));
    feed(&mut t, &mut h, "\x1b[1;2Hx");
    assert_eq!(t.selection_text(), None);
}

#[test]
fn selection_is_per_screen() {
    let (mut t, mut h) = new(5, 2);
    feed(&mut t, &mut h, "abc");
    t.selection_start(0, 0, Snap::Word);
    feed(&mut t, &mut h, "\x1b[?1049h");
    assert!(!t.selected(0, 0));
    feed(&mut t, &mut h, "\x1b[?1049l");
    assert!(t.selected(0, 0));
}

#[test]
fn print_selection() {
    let (mut t, mut h) = new(10, 2);
    feed(&mut t, &mut h, "foo bar");
    t.selection_start(1, 0, Snap::Word);
    t.print_selection(&mut h);
    assert_eq!(h.printed, b"foo");
}

#[test]
fn blink_attr_lookup() {
    let (mut t, mut h) = new(5, 3);
    assert!(!t.blinks());
    feed(&mut t, &mut h, "\r\n\r\n\x1b[5m    x");
    assert!(t.blinks());
    for y in 0..3 {
        t.take_dirty(y);
    }
    t.dirty_attr(Attr::BLINK);
    assert_eq!(
        [t.take_dirty(0), t.take_dirty(1), t.take_dirty(2)],
        [false, false, true]
    );
}

#[test]
fn huge_arguments_are_clamped() {
    let (mut t, mut h) = new(5, 3);
    feed(&mut t, &mut h, "\x1b[2147483647;2147483647H");
    assert_eq!(pos(&t), (4, 2));
    feed(
        &mut t,
        &mut h,
        "\x1b[2147483647@\x1b[2147483647P\x1b[2147483647L\x1b[99999b",
    );
    feed(&mut t, &mut h, "\x1b[-5T\x1b[-5L\x1b[-5@\x1b[-5P");
    assert_eq!(screen(&t), ["", "", ""]);
}

#[test]
fn urls_are_found_around_a_cell() {
    let (mut t, mut h) = new(40, 3);
    feed(&mut t, &mut h, "see https://a.example/x?q=1&r=%20. ok\r\n");
    feed(&mut t, &mut h, "ftp://no http:/no (http://b.example)");
    let url = Some("https://a.example/x?q=1&r=%20".to_string());
    assert_eq!(t.url_at(4, 0), url);
    assert_eq!(t.url_at(30, 0), url);
    // The full stop after it isn't part of it, nor what's around it.
    assert_eq!(t.url_at(33, 0), None);
    assert_eq!(t.url_at(3, 0), None);
    assert_eq!(t.url_at(2, 1), None);
    assert_eq!(t.url_at(12, 1), None);
    // Brackets end it, as in the patch.
    assert_eq!(t.url_at(20, 1).as_deref(), Some("http://b.example"));
    assert_eq!(t.url_at(35, 1), None);
}

#[test]
fn a_url_inside_another_is_part_of_it() {
    let (mut t, mut h) = new(60, 2);
    feed(&mut t, &mut h, "https://a.example/?to=https://b.example/");
    assert_eq!(
        t.url_at(30, 0).as_deref(),
        Some("https://a.example/?to=https://b.example/")
    );
}

#[test]
fn urls_go_on_across_wrapped_rows_and_into_history() {
    let (mut t, mut h) = new(10, 4);
    feed(&mut t, &mut h, "x https://wrap.example/abc\r\nnext");
    assert_eq!(screen(&t), ["x https://", "wrap.examp", "le/abc", "next"]);
    let url = Some("https://wrap.example/abc".to_string());
    assert_eq!(t.url_at(2, 0), url);
    assert_eq!(t.url_at(5, 2), url);
    // Not past the hard line end.
    assert_eq!(t.url_at(0, 3), None);

    feed(&mut t, &mut h, "\r\n");
    assert_eq!(history(&t), ["x https://"]);
    assert_eq!(t.url_at(0, 0), url);
    t.scroll_view(1);
    assert_eq!(t.url_at(2, 0), url);
}

#[test]
fn hovering_underlines_the_url_and_redraws_it() {
    let (mut t, mut h) = new(10, 4);
    feed(&mut t, &mut h, "x https://wrap.example\r\nplain");
    for y in 0..4 {
        t.take_dirty(y);
    }
    t.hover_url(Some((4, 1)));
    let hovered = |t: &Term| {
        (0..4)
            .flat_map(|y| (0..10).map(move |x| (x, y)))
            .filter(|&(x, y)| t.url_hovered(x, y))
            .count()
    };
    assert_eq!(hovered(&t), "https://wrap.example".len());
    assert!(!t.url_hovered(0, 0) && t.url_hovered(2, 0) && t.url_hovered(1, 1));
    assert!(t.take_dirty(0) && t.take_dirty(1) && t.take_dirty(2) && !t.take_dirty(3));

    // The same URL again: nothing to redraw.
    t.hover_url(Some((9, 0)));
    assert!(!t.take_dirty(0));

    // Off it: the underline goes.
    t.hover_url(Some((0, 3)));
    assert_eq!(hovered(&t), 0);
    assert!(t.take_dirty(0) && t.take_dirty(1));
    t.hover_url(None);
    assert!(!t.take_dirty(0));
}

#[test]
fn wide_characters_end_a_url() {
    let (mut t, mut h) = new(30, 2);
    feed(&mut t, &mut h, "https://a.example/漢字");
    assert_eq!(t.url_at(0, 0).as_deref(), Some("https://a.example/"));
    assert_eq!(t.url_at(18, 0), None);
    assert_eq!(t.url_at(19, 0), None);
}

/// `text` as an OSC 8 hyperlink to `uri`, with `params`.
fn link(params: &str, uri: &str, text: &str) -> String {
    format!("\x1b]8;{params};{uri}\x1b\\{text}\x1b]8;;\x1b\\")
}

#[test]
fn hyperlinks_open_their_uri() {
    let (mut t, mut h) = new(30, 2);
    let a = link("", "https://a.example/x;y", "Finished");
    feed(&mut t, &mut h, &format!("ok {a} in 0.1s"));
    assert_eq!(screen(&t), ["ok Finished in 0.1s", ""]);
    let uri = Some("https://a.example/x;y".to_string());
    assert_eq!(t.url_at(3, 0), uri);
    assert_eq!(t.url_at(10, 0), uri);
    assert_eq!(t.url_at(2, 0), None);
    assert_eq!(t.url_at(11, 0), None);
    // BEL ends it as well as ST.
    feed(
        &mut t,
        &mut h,
        "\r\n\x1b]8;;file:///tmp/a\x07f\x1b]8;;\x07g",
    );
    assert_eq!(t.url_at(0, 1).as_deref(), Some("file:///tmp/a"));
    assert_eq!(t.url_at(1, 1), None);
}

#[test]
fn a_hyperlink_goes_before_the_url_in_its_text() {
    let (mut t, mut h) = new(40, 1);
    let a = link("", "https://real.example/", "https://shown.example/");
    feed(&mut t, &mut h, &a);
    assert_eq!(t.url_at(5, 0).as_deref(), Some("https://real.example/"));
}

#[test]
fn hovering_a_hyperlink_underlines_all_of_it() {
    let (mut t, mut h) = new(20, 4);
    // Two pieces with one id are one link; without an id, two links.
    let piece = |text| link("id=7", "https://a.example/", text);
    let plain = |text| link("", "https://a.example/", text);
    feed(
        &mut t,
        &mut h,
        &format!("{}xx{}\r\n", piece("ab"), piece("cd")),
    );
    feed(&mut t, &mut h, &format!("{}xx{}", plain("ef"), plain("gh")));
    let hovered = |t: &Term| {
        (0..4)
            .flat_map(|y| (0..20).map(move |x| (x, y)))
            .filter(|&(x, y)| t.url_hovered(x, y))
            .collect::<Vec<_>>()
    };
    for y in 0..4 {
        t.take_dirty(y);
    }
    t.hover_url(Some((1, 0)));
    assert!(t.url_hovering());
    assert_eq!(hovered(&t), [(0, 0), (1, 0), (4, 0), (5, 0)]);
    assert!(t.take_dirty(0));
    t.hover_url(Some((4, 1)));
    assert_eq!(hovered(&t), [(4, 1), (5, 1)]);
    t.hover_url(Some((2, 1)));
    assert!(!t.url_hovering());
    assert_eq!(hovered(&t), []);
}

#[test]
fn erasing_unlinks() {
    let (mut t, mut h) = new(20, 2);
    feed(&mut t, &mut h, &link("", "https://a.example/", "abcdef"));
    feed(&mut t, &mut h, "\x1b[1;3H\x1b[K");
    assert_eq!(t.url_at(0, 0).as_deref(), Some("https://a.example/"));
    assert_eq!(t.url_at(2, 0), None);
    // Erasing while a link is open doesn't link the blanks either.
    feed(
        &mut t,
        &mut h,
        "\x1b]8;;https://b.example/\x1b\\\x1b[2;1H\x1b[K",
    );
    assert_eq!(t.url_at(5, 1), None);
    feed(&mut t, &mut h, "x");
    assert_eq!(t.url_at(0, 1).as_deref(), Some("https://b.example/"));
}

#[test]
fn hyperlinks_scroll_into_history_and_reflow() {
    let (mut t, mut h) = new(6, 2);
    feed(&mut t, &mut h, &link("", "https://a.example/", "abcdefgh"));
    feed(&mut t, &mut h, "\r\n\r\n");
    t.scroll_view(2);
    assert_eq!(t.url_at(1, 1).as_deref(), Some("https://a.example/"));
    t.resize(10, 2);
    t.scroll_view(1);
    assert_eq!(history(&t), ["abcdefgh"]);
    assert_eq!(t.url_at(7, 0).as_deref(), Some("https://a.example/"));
}

#[test]
fn wide_characters_keep_their_hyperlink() {
    let (mut t, mut h) = new(10, 1);
    feed(&mut t, &mut h, &link("", "https://a.example/", "漢"));
    assert_eq!(t.url_at(1, 0).as_deref(), Some("https://a.example/"));
}

#[test]
fn bad_hyperlinks_are_plain_text() {
    let (mut t, mut h) = new(20, 1);
    feed(&mut t, &mut h, &link("", "--help", "a"));
    feed(&mut t, &mut h, "\x1b]8;https://no.params/\x1b\\b");
    assert_eq!(screen(&t), ["ab"]);
    assert_eq!((t.url_at(0, 0), t.url_at(1, 0)), (None, None));
}

#[test]
fn unused_hyperlinks_are_freed() {
    let (mut t, mut h) = new(10, 1);
    let long = format!("https://a.example/{}", "a".repeat(2000));
    let mut highest = 0;
    for i in 0..2000 {
        feed(
            &mut t,
            &mut h,
            &format!("\r{}", link("", &format!("{long}{i}"), "x")),
        );
        highest = highest.max(t.row(0)[0].link);
    }
    // 4 MB of links, of which one is still on screen: the numbers of the
    // overwritten ones came round again.
    assert!(highest < 1000, "{highest}");
    assert_eq!(t.url_at(0, 0), Some(format!("{long}1999")));
}

/// A terminal whose cells are 2 × 3 pixels, for sixel images.
fn with_cells(cols: usize, rows: usize) -> (Term, Mock) {
    let (mut t, h) = new(cols, rows);
    t.set_cell_size(2, 3);
    (t, h)
}

/// Each cell's tile of its image, or `None`.
fn tiles(row: &[Cell]) -> Vec<Option<u16>> {
    row.iter().map(|c| (c.img != 0).then_some(c.tile)).collect()
}

const RED_SIXEL: &str = "#1;2;100;0;0";

#[test]
fn cells_stay_small() {
    // Images cost 4 bytes a cell.
    assert_eq!(size_of::<Cell>(), 20);
}

#[test]
fn size_reports() {
    // Not gated by allow_window_ops, which is off by default.
    let (mut t, mut h) = with_cells(10, 3);
    feed(&mut t, &mut h, "\x1b[14t");
    assert_eq!(h.tty(), "\x1b[4;9;20t");
    feed(&mut t, &mut h, "\x1b[16t");
    assert_eq!(h.tty(), "\x1b[6;3;2t");
    feed(&mut t, &mut h, "\x1b[18t");
    assert_eq!(h.tty(), "\x1b[8;3;10t");
    // Other window ops get nothing.
    feed(&mut t, &mut h, "\x1b[22;0t\x1b[11t");
    assert_eq!(h.tty(), "");
}

#[test]
fn pixel_size_reports_wait_for_the_cell_size() {
    let (mut t, mut h) = new(10, 3);
    feed(&mut t, &mut h, "\x1b[14t\x1b[16t\x1b[18t");
    assert_eq!(h.tty(), "\x1b[8;3;10t");
}

#[test]
fn xtsmgraphics() {
    let (mut t, mut h) = with_cells(10, 3);
    let mut ask = |q: &str| {
        feed(&mut t, &mut h, q);
        h.tty()
    };
    assert_eq!(ask("\x1b[?1;1S"), "\x1b[?1;0;256S");
    assert_eq!(ask("\x1b[?1;4S"), "\x1b[?1;0;256S");
    assert_eq!(ask("\x1b[?2;1S"), "\x1b[?2;0;20;9S");
    assert_eq!(ask("\x1b[?2;4S"), "\x1b[?2;0;4096;4096S");
    // Nothing can be changed.
    assert_eq!(ask("\x1b[?1;3;16S"), "\x1b[?1;3;0S");
    assert_eq!(ask("\x1b[?2;2S"), "\x1b[?2;3;0S");
    assert_eq!(ask("\x1b[?2;9S"), "\x1b[?2;2;0S");
    // ReGIS.
    assert_eq!(ask("\x1b[?3;1S"), "\x1b[?3;1;0S");
    // Without `?` it's still SU.
    feed(&mut t, &mut h, "a\r\n\x1b[S");
    assert_eq!(screen(&t)[0], "");
}

#[test]
fn a_sixel_image_covers_cells_from_the_cursor() {
    let (mut t, mut h) = with_cells(6, 4);
    // 3 × 12 pixels: 2 × 4 cells.
    feed(&mut t, &mut h, &format!("ab\x1bPq{RED_SIXEL}!3~-!3~\x1b\\"));
    assert_eq!(screen(&t), ["ab", "", "", ""]);
    for y in 0..4 {
        let n = 2 * y as u16;
        let want = [None, None, Some(n), Some(n + 1), None, None];
        assert_eq!(tiles(t.row(y)), want, "row {y}");
    }
    // On its last row, in its first column, as xterm.
    assert_eq!(pos(&t), (2, 3));
    let img = t.image(t.row(0)[2].img).unwrap();
    assert_eq!((img.width, img.height, img.cols, img.rows), (3, 12, 2, 4));
    assert_eq!(img.tile_cell(3), (1, 1));
    assert!(img.pixels.iter().all(|&p| p == 0xffff_0000));
}

#[test]
fn sixel_p2_1_leaves_unset_pixels_transparent() {
    let (mut t, mut h) = with_cells(4, 2);
    feed(&mut t, &mut h, &format!("\x1bP0;1q{RED_SIXEL}@\x1b\\"));
    let img = t.image(t.row(0)[0].img).unwrap();
    assert_eq!(img.pixels, [0xffff_0000]);
    feed(&mut t, &mut h, &format!("\x1bP0;1q{RED_SIXEL}?@\x1b\\"));
    let img = t.image(t.row(0)[0].img).unwrap();
    assert_eq!(img.pixels, [0, 0xffff_0000]);
    // Otherwise they're register 0's color, black.
    feed(&mut t, &mut h, &format!("\x1bPq{RED_SIXEL}?@\x1b\\"));
    let img = t.image(t.row(0)[0].img).unwrap();
    assert_eq!(img.pixels, [0xff00_0000, 0xffff_0000]);
}

#[test]
fn sixel_images_scroll_into_history() {
    let (mut t, mut h) = with_cells(4, 2);
    // 2 × 12 pixels: a column of 4 cells.
    feed(&mut t, &mut h, &format!("\x1bPq{RED_SIXEL}~~-~~\x1b\\"));
    let col = |rows: Vec<&[Cell]>| rows.iter().map(|r| r[0].tile).collect::<Vec<_>>();
    assert_eq!(col(t.hist.iter().map(Vec::as_slice).collect()), [0, 1]);
    assert_eq!(col(vec![t.row(0), t.row(1)]), [2, 3]);
    assert_eq!(pos(&t), (0, 1));
}

#[test]
fn sixel_images_are_cut_at_the_right_edge() {
    let (mut t, mut h) = with_cells(4, 2);
    feed(
        &mut t,
        &mut h,
        &format!("\x1b[4G\x1bPq{RED_SIXEL}!8~\x1b\\"),
    );
    assert_eq!(tiles(t.row(0)), [None, None, None, Some(0)]);
    assert_eq!(t.image(t.row(0)[3].img).unwrap().width, 2);
}

#[test]
fn sixel_images_are_cut_to_the_tiles_a_cell_can_number() {
    let (mut t, mut h) = new(300, 2);
    t.set_cell_size(1, 1);
    feed(&mut t, &mut h, "\x1bPq\"1;1;300;300\x1b\\");
    let img = t.image(t.hist[0][0].img).unwrap();
    assert_eq!((img.cols, img.rows), (300, 65536 / 300));
    assert_eq!(img.height, img.rows);
    assert_eq!(img.pixels.len(), 300 * img.rows);
}

#[test]
fn text_and_erasing_replace_an_images_tiles() {
    let (mut t, mut h) = with_cells(4, 2);
    // 8 × 6 pixels: 4 × 2 cells.
    feed(&mut t, &mut h, &format!("\x1bPq{RED_SIXEL}!8~\x1b\\"));
    feed(&mut t, &mut h, "\x1b[Hx\x1b[2;3H你");
    assert_eq!(screen(&t), ["x", "  你"]);
    assert_eq!(tiles(t.row(0)), [None, Some(1), Some(2), Some(3)]);
    assert_eq!(tiles(t.row(1)), [Some(4), Some(5), None, None]);
    feed(&mut t, &mut h, "\x1b[2J");
    assert!((0..2).all(|y| t.row(y).iter().all(|c| c.img == 0)));
}

#[test]
fn sixel_is_ignored_until_the_cell_size_is_known() {
    let (mut t, mut h) = new(4, 2);
    feed(&mut t, &mut h, &format!("\x1bPq{RED_SIXEL}!8~\x1b\\x"));
    assert_eq!(screen(&t), ["x", ""]);
    assert!(t.row(0).iter().all(|c| c.img == 0));
}

#[test]
fn cut_short_sixel_strings_show_nothing() {
    let (mut t, mut h) = with_cells(4, 2);
    // CAN cancels; any ESC but ST ends the string without acting on it.
    feed(&mut t, &mut h, &format!("\x1bPq{RED_SIXEL}~\x18"));
    feed(&mut t, &mut h, &format!("\x1bPq{RED_SIXEL}~\x1b[H\x07"));
    assert!(t.row(0).iter().all(|c| c.img == 0));
    assert_eq!(h.bells, 1);
}

#[test]
fn other_dcs_strings_are_not_images() {
    let (mut t, mut h) = with_cells(4, 2);
    // DECRQSS and XTGETTCAP end in `q` too.
    feed(&mut t, &mut h, "\x1bP$q~\x1b\\\x1bP+q~\x1b\\x");
    assert_eq!(screen(&t), ["x", ""]);
    assert!(t.row(0).iter().all(|c| c.img == 0));
    // Too many parameters for a sixel.
    feed(
        &mut t,
        &mut h,
        &format!("\r\x1bP{}q~\x1b\\", "1;".repeat(20)),
    );
    assert!(t.row(0).iter().all(|c| c.img == 0));
}

#[test]
fn image_rows_are_cut_not_rewrapped() {
    let (mut t, mut h) = with_cells(4, 3);
    // 8 × 3 pixels: a row of 4 cells.
    feed(&mut t, &mut h, &format!("\x1bPq{RED_SIXEL}!8F\x1b\\\nx"));
    t.resize(2, 3);
    assert_eq!(tiles(t.row(0)), [Some(0), Some(1)]);
    assert_eq!(screen(&t), ["", "x", ""]);
    t.resize(5, 3);
    assert_eq!(tiles(t.row(0)), [Some(0), Some(1), None, None, None]);
}

#[test]
fn unused_images_are_freed() {
    let (mut t, mut h) = new(80, 20);
    t.set_cell_size(10, 10);
    // 640 kB each, on top of the last.
    let mut highest = 0;
    let mut ids = Vec::new();
    for _ in 0..50 {
        feed(&mut t, &mut h, "\x1b[H\x1bPq\"1;1;800;200\x1b\\");
        highest = highest.max(t.row(0)[0].img);
        ids.push(t.image(t.row(0)[0].img).unwrap().id());
    }
    assert!(highest < 30, "{highest}");
    let last = t.image(t.row(19)[79].img).unwrap().id();
    // The frontend hears which went, each once, so it can let go too.
    let freed = t.take_freed_images();
    assert!(freed.len() > 20, "{}", freed.len());
    assert!(freed.iter().all(|id| ids.contains(id) && *id != last));
    assert!(t.take_freed_images().is_empty());
}

#[test]
fn the_oldest_images_go_when_they_take_too_much() {
    let (mut t, mut h) = new(80, 80);
    t.set_cell_size(50, 50);
    // 64 MB each: the third is one too many.
    let big = "\x1bPq\"1;1;4000;4000\x1b\\\n";
    feed(&mut t, &mut h, big);
    feed(&mut t, &mut h, big);
    // The first image's top row, now the oldest line.
    let first = t.image(t.hist[0][0].img).unwrap().id();
    feed(&mut t, &mut h, big);
    assert_eq!(t.take_freed_images(), [first]);
    assert!(
        t.hist[0].iter().all(|c| c.img == 0),
        "its cells let go of it"
    );
    assert!(t.hist[80].iter().all(|c| c.img != 0), "the second stays");
    assert!(t.image(t.row(0)[0].img).is_some());
}

#[test]
fn overlong_strings_are_ignored() {
    let (mut t, mut h) = new(4, 1);
    feed(
        &mut t,
        &mut h,
        &format!("\x1b]2;{}\x07", "a".repeat(5 << 20)),
    );
    assert_eq!(h.title, None);
    feed(&mut t, &mut h, "\x1b]2;ok\x07");
    assert_eq!(h.title, Some(Some("ok".into())));
}
