//! `$XDG_CONFIG_HOME/rsterm/rsterm.toml`. Every key is optional; the
//! defaults are st's `config.def.h`, except that no keys or mouse buttons
//! are bound. Unknown keys are errors, so a typo doesn't silently do
//! nothing. `rsterm.toml` in the repo lists them all.

use std::ffi::OsString;
use std::hash::Hash;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::str::FromStr;
use std::{env, fs};

use serde::Deserialize;

use crate::bindings::{Bindings, KeyChord, MOD1, Mods, MouseChord, Overrides, SHIFT};

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    /// Xft/fontconfig pattern.
    pub font: String,
    /// Inner border, in pixels: the least there is around the cells. The
    /// pixels left over when the window isn't a whole number of cells are
    /// split between the sides too.
    pub border_px: u32,
    /// Opacity of the default background, 0 to 1. Below 1 it needs a
    /// compositor.
    pub alpha: f32,
    /// Last resort for the program to run, after `-e`, `scroll`/`utmp`,
    /// `$SHELL` and `/etc/passwd`.
    pub shell: String,
    /// Run the shell through this utmp helper.
    pub utmp: Option<String>,
    /// Run the shell through this scrollback program, e.g. `scroll`.
    pub scroll: Option<String>,
    /// Lines of history kept above the main screen; 0 keeps none.
    pub scrollback_lines: u32,
    /// stty command for `-l`; extra command-line arguments are appended.
    pub stty_args: String,
    /// Reply to DA and DECID.
    pub vt_iden: String,
    /// Cell width and height multipliers.
    pub cw_scale: f32,
    pub ch_scale: f32,
    /// Characters that end a word for double-click selection.
    pub word_delimiters: String,
    /// Milliseconds.
    pub double_click_timeout: u32,
    pub triple_click_timeout: u32,
    pub allow_alt_screen: bool,
    /// Allow insecure window operations such as setting the clipboard.
    pub allow_window_ops: bool,
    /// Draw latency bounds, in milliseconds.
    pub min_latency: f64,
    pub max_latency: f64,
    /// Blink period in milliseconds; 0 disables blinking text.
    pub blink_timeout: u32,
    /// Underline and bar cursor thickness, in pixels.
    pub cursor_thickness: u32,
    /// -100 to 100; 0 disables the bell.
    pub bell_volume: i32,
    /// `$TERM`, and the default window class and name.
    pub term_name: String,
    /// Must match `it#` in the terminfo entry.
    pub tab_spaces: u32,
    pub cursor_shape: CursorShape,
    pub cols: u32,
    pub rows: u32,
    /// Pointer shape over the window: an X cursor name.
    pub mouse_shape: String,
    /// Pointer shape over a URL a click would open.
    pub url_mouse_shape: String,
    /// Pointer shape while an application has the mouse and
    /// `force_mouse_mod` isn't held.
    pub app_mouse_shape: String,
    /// Pointer colors, as palette indexes.
    pub mouse_fg: u8,
    pub mouse_bg: u8,
    /// Palette index used to show attributes the chosen font lacks.
    pub default_attr: u8,
    /// Held, these let mouse shortcuts and selection through while an
    /// application has the mouse.
    pub force_mouse_mod: Mods,
    /// Held while selecting, these make the selection rectangular.
    pub rect_select_mod: Mods,
    /// Program a clicked URL is passed to; empty turns clickable URLs off.
    pub url_opener: String,
    pub colors: Colors,
    /// Nothing is bound unless the file binds it.
    #[serde(rename = "shortcuts", deserialize_with = "bindings")]
    pub keys: Bindings<KeyChord>,
    #[serde(deserialize_with = "bindings")]
    pub mouse: Bindings<MouseChord>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CursorShape {
    Block,
    Underline,
    Bar,
    Snowman,
}

/// X color names or `#rrggbb`. X resources override them (`x::resources`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Colors {
    /// Palette 0–7.
    pub normal: [String; 8],
    /// Palette 8–15.
    pub bright: [String; 8],
    pub foreground: String,
    pub background: String,
    /// The cursor normally swaps the colors of the cell under it; these
    /// are for selected text and a reversed screen.
    pub cursor: String,
    /// The cursor over reversed (selected) text.
    pub reverse_cursor: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            font: "Liberation Mono:pixelsize=12:antialias=true:autohint=true".into(),
            border_px: 2,
            alpha: 1.0,
            shell: "/bin/sh".into(),
            utmp: None,
            scroll: None,
            scrollback_lines: 5000,
            stty_args: "stty raw pass8 nl -echo -iexten -cstopb 38400".into(),
            vt_iden: "\x1b[?62;4c".into(),
            cw_scale: 1.0,
            ch_scale: 1.0,
            word_delimiters: " ".into(),
            double_click_timeout: 300,
            triple_click_timeout: 600,
            allow_alt_screen: true,
            allow_window_ops: false,
            min_latency: 2.0,
            max_latency: 33.0,
            blink_timeout: 800,
            cursor_thickness: 2,
            bell_volume: 0,
            term_name: "st-256color".into(),
            tab_spaces: 8,
            cursor_shape: CursorShape::Block,
            cols: 80,
            rows: 24,
            mouse_shape: "xterm".into(),
            url_mouse_shape: "hand2".into(),
            app_mouse_shape: "left_ptr".into(),
            mouse_fg: 7,
            mouse_bg: 0,
            default_attr: 11,
            force_mouse_mod: Mods(SHIFT),
            rect_select_mod: Mods(MOD1),
            url_opener: "xdg-open".into(),
            colors: Colors::default(),
            keys: Bindings::new([]),
            mouse: Bindings::new([]),
        }
    }
}

impl Default for Colors {
    fn default() -> Self {
        let s = |names: [&str; 8]| names.map(String::from);
        Colors {
            normal: s([
                "black", "red3", "green3", "yellow3", "blue2", "magenta3", "cyan3", "gray90",
            ]),
            bright: s([
                "gray50", "red", "green", "yellow", "#5c5cff", "magenta", "cyan", "white",
            ]),
            foreground: "gray90".into(),
            background: "black".into(),
            cursor: "#cccccc".into(),
            reverse_cursor: "#555555".into(),
        }
    }
}

/// A `[shortcuts]` or `[mouse]` table. Nothing is bound by default, so the
/// table is all the bindings there are.
fn bindings<'de, D, C>(d: D) -> Result<Bindings<C>, D::Error>
where
    D: serde::Deserializer<'de>,
    C: Copy + Eq + Hash + FromStr<Err = String>,
{
    let mut b = Bindings::new([]);
    b.merge(Overrides::deserialize(d)?);
    Ok(b)
}

/// `$XDG_CONFIG_HOME/rsterm/rsterm.toml`, else `$HOME/.config/rsterm/rsterm.toml`.
/// `None` when neither variable is set.
pub fn path() -> Option<PathBuf> {
    path_from(env::var_os("XDG_CONFIG_HOME"), env::var_os("HOME"))
}

fn path_from(xdg: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let set = |v: Option<OsString>| v.filter(|v| !v.is_empty()).map(PathBuf::from);
    let dir = set(xdg).or_else(|| set(home).map(|h| h.join(".config")))?;
    Some(dir.join("rsterm/rsterm.toml"))
}

impl Config {
    /// The config file, or the defaults if there isn't one.
    pub fn load() -> Result<Config, String> {
        let Some(path) = path() else {
            return Ok(Config::default());
        };
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Config::default()),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Config::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Config, String> {
        let config: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        config.validate()?;
        Ok(config)
    }

    /// Checks what serde's types can't. Run again after the command line
    /// has been applied.
    pub fn validate(&self) -> Result<(), String> {
        let check = |ok: bool, what: &str| if ok { Ok(()) } else { Err(what.to_string()) };
        check(!self.font.is_empty(), "font can't be empty")?;
        check(!self.term_name.is_empty(), "term_name can't be empty")?;
        for (key, shape) in [
            ("mouse_shape", &self.mouse_shape),
            ("url_mouse_shape", &self.url_mouse_shape),
            ("app_mouse_shape", &self.app_mouse_shape),
        ] {
            check(
                crate::x::cursor_shape(shape).is_some(),
                &format!("{key} {shape:?} isn't an X cursor font name"),
            )?;
        }
        check(self.tab_spaces > 0, "tab_spaces must be at least 1")?;
        check(
            self.cols > 0 && self.rows > 0,
            "cols and rows must be at least 1",
        )?;
        check(
            (-100..=100).contains(&self.bell_volume),
            "bell_volume must be -100 to 100",
        )?;
        check((0.0..=1.0).contains(&self.alpha), "alpha must be 0 to 1")?;
        for (name, v) in [("cw_scale", self.cw_scale), ("ch_scale", self.ch_scale)] {
            check(v.is_finite() && v > 0.0, &format!("{name} must be above 0"))?;
        }
        check(
            self.min_latency > 0.0
                && self.min_latency <= self.max_latency
                && self.max_latency.is_finite(),
            "need 0 < min_latency <= max_latency",
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::{Action, CONTROL, MOD4};
    use x11::keysym::*;

    #[test]
    fn empty_file_is_the_defaults() {
        assert_eq!(Config::parse(""), Ok(Config::default()));
        Config::default().validate().unwrap();
    }

    /// The shipped example sets every key to its default, so it can't drift,
    /// and binds a minimal set to start from, since nothing is bound by
    /// default.
    #[test]
    fn example_file_is_the_defaults() {
        let mut c = Config::parse(include_str!("../rsterm.toml")).unwrap();
        assert_eq!(c.keys.len(), 2);
        assert_eq!(c.keys.key(XK_c.into(), MOD1), Some(&Action::ClipboardCopy));
        assert_eq!(c.keys.key(XK_v.into(), MOD1), Some(&Action::ClipboardPaste));
        assert_eq!(c.mouse.len(), 5);
        assert_eq!(
            c.mouse.button(2, CONTROL | SHIFT),
            Some(&Action::SelectionPaste)
        );
        assert_eq!(c.mouse.button(4, 0), Some(&Action::ScrollUp(3)));
        assert_eq!(c.mouse.button(4, CONTROL), Some(&Action::ScrollPageUp));
        assert_eq!(c.mouse.button(5, 0), Some(&Action::ScrollDown(3)));
        assert_eq!(c.mouse.button(5, CONTROL), Some(&Action::ScrollPageDown));
        assert_eq!(c.mouse.button(4, SHIFT), None);

        let d = Config::default();
        (c.keys, c.mouse) = (d.keys.clone(), d.mouse.clone());
        assert_eq!(c, d);
    }

    #[test]
    fn nothing_is_bound_by_default() {
        let c = Config::default();
        assert!(c.keys.is_empty());
        assert!(c.mouse.is_empty());
    }

    #[test]
    fn partial_file() {
        let c = Config::parse(
            r##"
            font = "Terminus:size=14"
            cursor_shape = "bar"
            rect_select_mod = "Ctrl+Alt"

            [colors]
            background = "#101010"

            [shortcuts]
            "Super+c" = "clipboard_copy"
            "Ctrl+Shift+c" = "none"
            "##,
        )
        .unwrap();
        let d = Config::default();
        assert_eq!(c.font, "Terminus:size=14");
        assert_eq!(c.cursor_shape, CursorShape::Bar);
        assert_eq!(c.rect_select_mod, Mods(CONTROL | MOD1));
        assert_eq!(c.colors.background, "#101010");
        assert_eq!(c.colors.normal, d.colors.normal);
        assert_eq!(c.keys.key(XK_c.into(), MOD4), Some(&Action::ClipboardCopy));
        // Unbinding what isn't bound is harmless, so old files still load.
        assert_eq!(c.keys.key(XK_C.into(), CONTROL | SHIFT), None);
        assert_eq!(c.keys.len(), 1);
        assert_eq!(c.mouse, d.mouse);
    }

    #[test]
    fn errors_name_the_problem() {
        for (toml, want) in [
            ("fnot = \"x\"", "unknown field `fnot`"),
            (
                "[colors]\nnormal = [\"black\"]",
                "expected an array of length 8",
            ),
            ("cols = -1", "invalid value"),
            ("cursor_shape = \"box\"", "unknown variant `box`"),
            ("tab_spaces = 0", "tab_spaces must be at least 1"),
            ("bell_volume = 101", "bell_volume"),
            ("min_latency = 40.0", "min_latency <= max_latency"),
            ("cw_scale = 0.0", "cw_scale must be above 0"),
            ("alpha = 1.5", "alpha must be 0 to 1"),
            ("mouse_shape = \"ibeam\"", "isn't an X cursor font name"),
            ("url_mouse_shape = \"\"", "url_mouse_shape \"\" isn't"),
            (
                "app_mouse_shape = \"default\"",
                "app_mouse_shape \"default\" isn't",
            ),
            (
                "force_mouse_mod = \"Any\"",
                "Any is only allowed in shortcuts",
            ),
            ("[mouse]\n\"Button9000\" = \"none\"", "unknown button"),
        ] {
            let err = Config::parse(toml).unwrap_err();
            assert!(err.contains(want), "{toml:?}: {err}");
        }
    }

    #[test]
    fn errors_have_line_numbers() {
        let err = Config::parse("font = \"x\"\n\n[shortcuts]\n\"Ctrl+Bogus\" = \"zoom_in\"\n")
            .unwrap_err();
        assert!(err.contains("line 4"), "{err}");
    }

    #[test]
    fn config_path() {
        let os = |s: &str| Some(OsString::from(s));
        let p = |x, h| path_from(x, h).map(|p| p.to_string_lossy().into_owned());
        assert_eq!(
            p(os("/x"), os("/h")).as_deref(),
            Some("/x/rsterm/rsterm.toml")
        );
        assert_eq!(
            p(os(""), os("/h")).as_deref(),
            Some("/h/.config/rsterm/rsterm.toml")
        );
        assert_eq!(
            p(None, os("/h")).as_deref(),
            Some("/h/.config/rsterm/rsterm.toml")
        );
        assert_eq!(p(None, None), None);
    }
}
