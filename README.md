# rsterm

A Rust port of [st](https://st.suckless.org/), the suckless terminal, for X11.

rsterm keeps st's terminal emulation, command-line flags and terminfo entry,
and adds the handful of patches most st users end up applying anyway. The
other big change: you configure it with a TOML file instead of editing
`config.h` and recompiling.

## What's different from st

### st patches applied

These are built in. Where rsterm does something
different from the original patch, the second column says so.

| Patch | In rsterm |
|---|---|
| [alpha](https://st.suckless.org/patches/alpha/) | The `alpha` setting or `-A` makes the default background translucent. Cells with an explicit background color stay opaque. A program changing the background with OSC 11 keeps the alpha. Needs a compositor. |
| [anysize](https://st.suckless.org/patches/anysize/) | The window can be any size, not just whole cells. The grid stays anchored at the top-left, and leftover pixels go on the right and bottom (the patch's "expected" variant, not the centred one). |
| [scrollback-reflow-standalone](https://st.suckless.org/patches/scrollback-reflow-standalone/) | History of `scrollback_lines` lines, rewrapped on resize. The line with the cursor and anything below it is cut, not rewrapped, as in xterm, so shells redraw their prompt cleanly. A selection stays put as its text scrolls (like the patch's extended selection), so you can drag past the edge to select more than a screenful. |
| [clickurl-nocontrol](https://st.suckless.org/patches/clickurl-nocontrol/) | Clicking an `http://` or `https://` URL opens it with `url_opener`, no modifier needed. Only the URL under the pointer is underlined, a URL wrapped across rows is still one URL, and dragging from a URL still selects. OSC 8 hyperlinks (`ls --hyperlink`, cargo, ...) work the same way and open their target. |
| [clipboard](https://st.suckless.org/patches/clipboard/) | Left out on purpose: selecting only sets PRIMARY, as in plain st, and copying to CLIPBOARD is an explicit `clipboard_copy` (Alt+c in the example config below). OSC 52 sets both, and only with `allow_window_ops`. |
| [dynamic-cursor-color](https://st.suckless.org/patches/dynamic-cursor-color/) | The block cursor shows the cell under it with its colors swapped; the underline and bar cursors take the text color. The configured cursor colors only apply over selected text and on a reversed screen. |
| [xresources](https://st.suckless.org/patches/xresources/) | Colors only: `rsterm.color0`–`color15`, `foreground`, `background`, `cursorColor` and `cursorColorReverse` are read at startup and override the config file. Wildcards like `*color0` (what pywal writes) work. |
| [glyph_wide_support](https://st.suckless.org/patches/glyph_wide_support/) | Glyphs wider than a cell, such as Nerd Font icons, are drawn whole instead of cut off at the cell edge. |

### Other changes

- **Sixel images.** Images are attached to cells, so they scroll into the
  history like text. rsterm advertises sixel in its DA reply and answers
  XTSMGRAPHICS and the `CSI 14/16/18 t` size queries, which is what lf,
  yazi, chafa and lsix need.
- **Mouse wheel scrolls the history.** On the alternate screen (less, vim),
  which has no history, it sends ^Y/^E instead, which scrolls those
  programs. How far each notch goes is up to the `[mouse]` table.
- **Nothing is bound by default.** Every shortcut, including st's
  Ctrl+Shift+c/v, zoom and print keys, comes from the config file. Unbound
  keys go to the program. See [Shortcuts](#shortcuts).
- **Pointer shape follows the mouse mode.** It's an I-beam normally, an
  arrow while a program like nvim has the mouse, and a hand over URLs.
  Each is configurable.
- **Faster scrolling.** Scrolling moves the existing pixels and redraws
  only rows that changed, instead of redrawing the whole screen.
- **Color fonts.** Xft can't draw COLR fonts (such as current Noto Color
  Emoji). rsterm refuses one as the main font with an error instead of
  crashing, and skips it as a fallback, so those emoji draw as blanks.

## Configuration

rsterm reads `$XDG_CONFIG_HOME/rsterm/rsterm.toml`, or
`~/.config/rsterm/rsterm.toml` when `XDG_CONFIG_HOME` is unset. It's read
once at startup.

The file is optional, and so is every key in it: a missing key keeps st's
default. Unknown keys and bad values are errors, not warnings. rsterm
won't start and tells you the file, line and column, so a typo never
silently does nothing.

[`rsterm.toml`](rsterm.toml) in this repo lists every key with its default
and a comment on what it does (`make install` puts it in
`/usr/local/share/rsterm/`). Copy it as a starting point, or start from an
empty file and add only what you want to change. For example:

```toml
font = "TerminessTTF Nerd Font:pixelsize=18"
alpha = 0.8

[shortcuts]
"Alt+c" = "clipboard_copy"
"Alt+v" = "clipboard_paste"

[mouse]
"Any+Button2" = "selection_paste"
"Button4" = { scroll_up = 3 }
"Ctrl+Button4" = "scroll_page_up"
"Button5" = { scroll_down = 3 }
"Ctrl+Button5" = "scroll_page_down"
```

What wins when the same thing is set in more than one place:

1. Command-line flags (`-f`, `-A`, `-g`, `-c`, `-n`, ...)
2. X resources, for colors only
3. `rsterm.toml`
4. Built-in defaults

Programs can still change colors at runtime with OSC 4/10/11/12, as in st.

### Settings

Top-level keys, grouped as in `rsterm.toml`. Defaults are there.

**Appearance**

| Key | What it does |
|---|---|
| `font` | Xft font pattern, e.g. `"Monospace:pixelsize=14"`. See fonts-conf(5). `-f` overrides it. |
| `border_px` | Padding around the grid, in pixels. |
| `alpha` | Opacity of the default background, 0 to 1. Below 1 needs a compositor. `-A` overrides it. |
| `cw_scale`, `ch_scale` | Cell width and height multipliers, for looser or tighter spacing. |
| `cursor_shape` | `block`, `underline`, `bar` or `snowman`. Programs can change it. |
| `cursor_thickness` | Underline and bar cursor thickness, in pixels. |
| `cols`, `rows` | Initial size in cells. `-g` overrides it. |
| `mouse_shape` | Pointer shape, an X cursor font name (`xterm`, `left_ptr`, ...). |
| `app_mouse_shape` | Pointer shape while a program has the mouse. |
| `url_mouse_shape` | Pointer shape over a URL or hyperlink. |
| `mouse_fg`, `mouse_bg` | Pointer colors, as palette indexes. |
| `default_attr` | Palette index used to show bold or italic when the font lacks that style. |
| `blink_timeout` | Blink period for blinking text, in milliseconds; 0 disables it. |
| `min_latency`, `max_latency` | How long rsterm waits for output to settle before drawing, in milliseconds. |

**Terminal**

| Key | What it does |
|---|---|
| `term_name` | `$TERM`, and the default window class and name. The terminfo entry must exist, here and on hosts you ssh into. |
| `tab_spaces` | Tab width. Must match `it#` in the terminfo entry. |
| `shell` | Last-resort program to run, after `-e`, `$SHELL` and `/etc/passwd`. |
| `utmp`, `scroll` | Run the shell through a utmp helper or the `scroll` program. Unset by default. |
| `scrollback_lines` | Lines of history kept above the screen; 0 keeps none. |
| `stty_args` | How `-l` sets up a serial line. |
| `vt_iden` | Reply to DA and DECID. The default advertises sixel. |
| `allow_alt_screen` | Allow the alternate screen. `-a` turns it off. |
| `allow_window_ops` | Let programs do insecure window operations, such as setting the clipboard with OSC 52. Off by default. |
| `bell_volume` | -100 to 100; 0 disables the bell. |

**Selection and URLs**

| Key | What it does |
|---|---|
| `word_delimiters` | Characters that end a word on double-click. |
| `double_click_timeout`, `triple_click_timeout` | In milliseconds. |
| `rect_select_mod` | Modifier held while selecting for a rectangular selection. Default `"Alt"`. |
| `force_mouse_mod` | Modifier that lets selection, URL clicks and mouse shortcuts through while a program has the mouse. Default `"Shift"`; `"none"` turns it off. |
| `url_opener` | Program a clicked URL is passed to. Default `xdg-open`; `""` turns URL clicking off. |

### Colors

```toml
[colors]
normal = ["black", "red3", "green3", "yellow3", "blue2", "magenta3", "cyan3", "gray90"]
bright = ["gray50", "red", "green", "yellow", "#5c5cff", "magenta", "cyan", "white"]
foreground = "gray90"
background = "black"
cursor = "#cccccc"
reverse_cursor = "#555555"
```

`normal` and `bright` are palette entries 0–7 and 8–15. Colors are X color
names or `#rrggbb`. Because of the dynamic cursor color, `cursor` and
`reverse_cursor` are only used over selected text and on a reversed screen.
X resources override all of these (see [xresources](#st-patches-applied)
above). With `-n` or `-c`, resources are looked up under that name instead
of `rsterm`/`Rsterm`.

### Shortcuts

`[shortcuts]` binds keys and `[mouse]` binds mouse buttons. These two
tables are all the shortcuts there are: nothing is bound by default, and
anything they don't name goes to the program.

```toml
[shortcuts]
"Ctrl+Shift+c" = "clipboard_copy"
"Shift+Prior" = "scroll_page_up"
"Any+Print" = "print_selection"
"Ctrl+Shift+F1" = { send = "make\r" }

[mouse]
"Shift+Button4" = { scroll_up = 10 }
```

A chord is modifiers and a key, joined with `+`:

- **Modifiers:** `Shift`, `Ctrl`, `Alt`, `Super`, `Mod1`–`Mod5`.
- **Keys:** X keysym names, as `xev` prints them (`c`, `Prior`, `Home`,
  `F1`, `Print`, ...).
- **Buttons:** `Button1`–`Button255`. Button 4 and 5 are the wheel.
  Buttons 1–3 fire on release, the rest on press. Binding `Button1`
  disables selection.
- **`Any+`** matches whatever modifiers are held, but only if no chord
  names those modifiers exactly. That's how `"Any+Print"` and
  `"Shift+Print"` can both be bound.

Actions:

| Action | What it does |
|---|---|
| `clipboard_copy` | Copy the selection to CLIPBOARD. |
| `clipboard_paste` | Paste from CLIPBOARD. |
| `selection_paste` | Paste from PRIMARY (the last selection). |
| `scroll_page_up`, `scroll_page_down` | Scroll history a page at a time. |
| `scroll_to_top`, `scroll_to_bottom` | Jump to the top of history, or back to the screen. |
| `{ scroll_up = n }`, `{ scroll_down = n }` | Scroll history `n` lines. |
| `zoom_in`, `zoom_out`, `zoom_reset` | Change the font size. |
| `{ send = "..." }` | Type a string to the program. TOML escapes work: `"\u001b"` is Esc. |
| `print_screen`, `print_selection` | Write the screen or selection to the `-o` file. |
| `toggle_printer` | Toggle copying all output to the `-o` file. |
| `send_break` | Send a break on the serial line (`-l`). |
| `numlock` | Toggle whether the keypad types digits even in application mode. |

On the alternate screen, keys bound to scrolling go to the program as if
unbound, and mouse buttons bound to scrolling send ^Y/^E.

`rsterm.toml` has st's full set of shortcuts, commented out, if you want
st's bindings back.

## Building

Needs Rust and the libX11, libXft, libXrender and fontconfig headers
(plus libXfixes for the tests).

    make
    make test

`make test` drives the real binary in a private Xvfb when `Xvfb` is
installed, and skips those tests when it isn't.

## Installing

    make
    sudo make install

Installs the binary, the man page, the documented defaults as
`/usr/local/share/rsterm/rsterm.toml`, and st's terminfo entries with
`tic -sx st.info`. `TERM` is `st-256color`, so hosts you ssh into need that
entry too; most already ship it, and `rsterm(1)` shows how to copy it.

`PREFIX` and `MANPREFIX` work as in st. Staged installs need `TERMINFODIR`
as well, e.g. `make install DESTDIR=pkg TERMINFODIR=/usr/share/terminfo`.

## License

MIT, see [LICENSE](LICENSE).

