//! Keyboard and mouse shortcuts as written in `rsterm.toml`:
//! `"Ctrl+Shift+c" = "clipboard_copy"`, `"Shift+Button4" = { send = "…" }`,
//! `"Button4" = { scroll_up = 3 }`.
//!
//! A chord is modifiers then a key (an X keysym name) or `ButtonN`, joined
//! by `+`. `Any` stands for st's `XK_ANY_MOD`: the chord matches whatever
//! modifiers are held, but only when no chord names them exactly. In st that
//! came from table order; a TOML table has none, so the rule is explicit.

use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;
use std::str::FromStr;

use serde::de::{self, Deserialize, Deserializer, MapAccess, Visitor};

use crate::x::{self, KeySym};

pub const SHIFT: u32 = x11::xlib::ShiftMask;
pub const CONTROL: u32 = x11::xlib::ControlMask;
pub const MOD1: u32 = x11::xlib::Mod1Mask;
pub const MOD2: u32 = x11::xlib::Mod2Mask;
pub const MOD3: u32 = x11::xlib::Mod3Mask;
pub const MOD4: u32 = x11::xlib::Mod4Mask;
pub const MOD5: u32 = x11::xlib::Mod5Mask;

/// State bits never matched on: numlock (`Mod2`) and the keyboard group
/// bits (st's `XK_SWITCH_MOD`), as st's `ignoremod`, and mouse buttons
/// held down, so the wheel and keys work mid-drag.
pub const IGNORED: u32 = MOD2
    | (1 << 13)
    | (1 << 14)
    | x11::xlib::Button1Mask
    | x11::xlib::Button2Mask
    | x11::xlib::Button3Mask
    | x11::xlib::Button4Mask
    | x11::xlib::Button5Mask;

/// A set of modifier masks, written `"Shift"`, `"Ctrl+Alt"` or `"none"`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Mods(pub u32);

impl Mods {
    pub const NONE: Mods = Mods(0);

    fn parse(s: &str) -> Result<Mods, String> {
        if s.eq_ignore_ascii_case("none") {
            return Ok(Mods::NONE);
        }
        let mut mods = 0;
        for name in s.split('+') {
            let bit = modifier(name)?.ok_or("Any is only allowed in shortcuts")?;
            if mods & bit != 0 {
                return Err(format!("{name} is given twice"));
            }
            mods |= bit;
        }
        Ok(Mods(mods))
    }

    pub fn contains(self, other: Mods) -> bool {
        self.0 & other.0 == other.0
    }
}

/// The mask for a modifier name; `None` for `Any`.
fn modifier(name: &str) -> Result<Option<u32>, String> {
    let bit = match name.to_ascii_lowercase().as_str() {
        "any" => return Ok(None),
        "shift" => SHIFT,
        "ctrl" | "control" => CONTROL,
        "alt" | "mod1" => MOD1,
        "mod2" => MOD2,
        "mod3" => MOD3,
        "super" | "mod4" => MOD4,
        "mod5" => MOD5,
        "" => return Err("empty modifier".into()),
        _ => return Err(format!("unknown modifier {name:?}")),
    };
    Ok(Some(bit))
}

/// Which modifier states a chord matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModMatch {
    /// Exactly these, ignoring [`IGNORED`].
    Exact(Mods),
    /// Anything, when no `Exact` chord matches.
    Any,
}

/// Splits `"Ctrl+Shift+x"` into the modifiers and `"x"`.
fn split_chord(s: &str) -> Result<(ModMatch, &str), String> {
    let (mods, key) = match s.rsplit_once('+') {
        Some((mods, key)) => (Some(mods), key),
        None => (None, s),
    };
    if key.is_empty() {
        return Err("missing key (write + as \"plus\")".into());
    }
    let Some(mods) = mods else {
        return Ok((ModMatch::Exact(Mods::NONE), key));
    };
    let mut bits = 0;
    let mut any = false;
    for name in mods.split('+') {
        match modifier(name)? {
            None => any = true,
            Some(bit) if bits & bit != 0 => return Err(format!("{name} is given twice")),
            Some(bit) => bits |= bit,
        }
    }
    match (any, bits) {
        (false, _) => Ok((ModMatch::Exact(Mods(bits)), key)),
        (true, 0) => Ok((ModMatch::Any, key)),
        (true, _) => Err("Any can't be combined with other modifiers".into()),
    }
}

/// A key plus modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyChord {
    pub mods: ModMatch,
    pub key: KeySym,
}

impl FromStr for KeyChord {
    type Err = String;

    fn from_str(s: &str) -> Result<KeyChord, String> {
        let (mods, name) = split_chord(s)?;
        let key = x::keysym_from_name(name).ok_or_else(|| format!("unknown key {name:?}"))?;
        // X reports the keysym after Shift is applied, so `Ctrl+Shift+c`
        // arrives as `C`; store the form that will actually be seen.
        let (lower, upper) = x::keysym_cases(key);
        let key = match mods {
            ModMatch::Exact(m) if m.contains(Mods(SHIFT)) => upper,
            ModMatch::Exact(_) => lower,
            ModMatch::Any => key,
        };
        Ok(KeyChord { mods, key })
    }
}

/// A mouse button plus modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MouseChord {
    pub mods: ModMatch,
    pub button: u32,
}

impl FromStr for MouseChord {
    type Err = String;

    fn from_str(s: &str) -> Result<MouseChord, String> {
        let (mods, name) = split_chord(s)?;
        let button = name
            .strip_prefix("Button")
            .and_then(|n| n.parse().ok())
            .filter(|n| (1..=255).contains(n))
            .ok_or_else(|| format!("unknown button {name:?}, want Button1 to Button255"))?;
        Ok(MouseChord { mods, button })
    }
}

/// Buttons 1–3 act on release, like st's middle-click paste; the rest are
/// wheel steps and act on press.
pub fn acts_on_release(button: u32) -> bool {
    button <= 3
}

/// What a shortcut does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    SendBreak,
    TogglePrinter,
    PrintScreen,
    PrintSelection,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ClipboardCopy,
    ClipboardPaste,
    SelectionPaste,
    Numlock,
    /// Write these bytes to the terminal's input.
    Send(String),
    /// Scroll the view this many lines back into history, or forward.
    ScrollUp(u32),
    ScrollDown(u32),
    ScrollPageUp,
    ScrollPageDown,
    ScrollToTop,
    ScrollToBottom,
}

impl Action {
    const NAMED: [(&str, Action); 15] = [
        ("send_break", Action::SendBreak),
        ("toggle_printer", Action::TogglePrinter),
        ("print_screen", Action::PrintScreen),
        ("print_selection", Action::PrintSelection),
        ("zoom_in", Action::ZoomIn),
        ("zoom_out", Action::ZoomOut),
        ("zoom_reset", Action::ZoomReset),
        ("clipboard_copy", Action::ClipboardCopy),
        ("clipboard_paste", Action::ClipboardPaste),
        ("selection_paste", Action::SelectionPaste),
        ("numlock", Action::Numlock),
        ("scroll_page_up", Action::ScrollPageUp),
        ("scroll_page_down", Action::ScrollPageDown),
        ("scroll_to_top", Action::ScrollToTop),
        ("scroll_to_bottom", Action::ScrollToBottom),
    ];

    /// Scrolls through history.
    pub fn scrolls(&self) -> bool {
        matches!(
            self,
            Action::ScrollUp(_)
                | Action::ScrollDown(_)
                | Action::ScrollPageUp
                | Action::ScrollPageDown
                | Action::ScrollToTop
                | Action::ScrollToBottom
        )
    }

    fn named(name: &str) -> Option<Action> {
        Action::NAMED
            .into_iter()
            .find(|(n, _)| *n == name)
            .map(|(_, a)| a)
    }
}

/// Chords to actions, keyed by `KeyChord` or `MouseChord`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bindings<C: Eq + Hash>(HashMap<C, Action>);

impl<C: Copy + Eq + Hash> Bindings<C> {
    pub fn new(pairs: impl IntoIterator<Item = (C, Action)>) -> Self {
        Bindings(pairs.into_iter().collect())
    }

    /// Applies a config file's table: each chord replaces any binding for
    /// the same chord, and `"none"` removes it.
    pub fn merge(&mut self, user: Overrides<C>) {
        for (chord, action) in user.0 {
            match action {
                Some(action) => self.0.insert(chord, action),
                None => self.0.remove(&chord),
            };
        }
    }

    fn lookup(&self, exact: C, any: C) -> Option<&Action> {
        self.0.get(&exact).or_else(|| self.0.get(&any))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Bindings<KeyChord> {
    /// The action for `key` pressed with X modifier `state`.
    pub fn key(&self, key: KeySym, state: u32) -> Option<&Action> {
        let mods = ModMatch::Exact(Mods(state & !IGNORED));
        self.lookup(
            KeyChord { mods, key },
            KeyChord {
                mods: ModMatch::Any,
                key,
            },
        )
    }
}

impl Bindings<MouseChord> {
    /// The action for `button` with X modifier `state`.
    pub fn button(&self, button: u32, state: u32) -> Option<&Action> {
        self.button_forced(button, state, 0)
    }

    /// As `button`, but an exact chord also matches with the `force` mods
    /// held on top (st's `forcemousemod`), since those are held to get
    /// past a program that has the mouse.
    pub fn button_forced(&self, button: u32, state: u32, force: u32) -> Option<&Action> {
        let exact = |state: u32| MouseChord {
            mods: ModMatch::Exact(Mods(state & !IGNORED)),
            button,
        };
        self.0
            .get(&exact(state))
            .or_else(|| self.0.get(&exact(state & !force)))
            .or_else(|| {
                self.0.get(&MouseChord {
                    mods: ModMatch::Any,
                    button,
                })
            })
    }
}

/// A `[shortcuts]` or `[mouse]` table from the config file; `None` is
/// `"none"`. Two spellings of one chord are an error, since which one wins
/// would be arbitrary.
#[derive(Debug)]
pub struct Overrides<C>(Vec<(C, Option<Action>)>);

impl<'de> Deserialize<'de> for Mods {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Mods::parse(&s).map_err(de::Error::custom)
    }
}

/// A chord and how it was written. Parsing it as the key, rather than
/// after, keeps the key's position in errors.
struct Spelled<C> {
    name: String,
    chord: C,
}

impl<'de, C: FromStr<Err = String>> Deserialize<'de> for Spelled<C> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let name = String::deserialize(d)?;
        let chord = name
            .parse()
            .map_err(|e| de::Error::custom(format!("{name:?}: {e}")))?;
        Ok(Spelled { name, chord })
    }
}

/// An action name, `"none"`, `{ send = "…" }`, `{ scroll_up = n }` or
/// `{ scroll_down = n }`.
struct ActionOrNone(Option<Action>);

impl<'de> Deserialize<'de> for ActionOrNone {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;

        impl<'de> Visitor<'de> for V {
            type Value = ActionOrNone;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str(
                    "an action name, \"none\", { send = \"...\" }, { scroll_up = n } \
                     or { scroll_down = n }",
                )
            }

            fn visit_str<E: de::Error>(self, s: &str) -> Result<ActionOrNone, E> {
                if s == "none" {
                    return Ok(ActionOrNone(None));
                }
                Action::named(s)
                    .map(|a| ActionOrNone(Some(a)))
                    .ok_or_else(|| {
                        let names: Vec<_> = Action::NAMED.iter().map(|(n, _)| *n).collect();
                        E::custom(format!(
                            "unknown action {s:?}, want one of: {}",
                            names.join(", ")
                        ))
                    })
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ActionOrNone, A::Error> {
                const FIELDS: &[&str] = &["send", "scroll_up", "scroll_down"];
                let mut action = None;
                while let Some(key) = map.next_key::<String>()? {
                    if action.is_some() {
                        return Err(de::Error::custom(format!(
                            "one of {} only",
                            FIELDS.join(", ")
                        )));
                    }
                    let lines = |n: u32| {
                        if n == 0 {
                            Err(de::Error::custom(format!("{key} must be at least 1")))
                        } else {
                            Ok(n)
                        }
                    };
                    action = Some(match key.as_str() {
                        "send" => Action::Send(map.next_value()?),
                        "scroll_up" => Action::ScrollUp(lines(map.next_value()?)?),
                        "scroll_down" => Action::ScrollDown(lines(map.next_value()?)?),
                        _ => return Err(de::Error::unknown_field(&key, FIELDS)),
                    });
                }
                let action = action.ok_or_else(|| de::Error::missing_field("send"))?;
                Ok(ActionOrNone(Some(action)))
            }
        }

        d.deserialize_any(V)
    }
}

impl<'de, C: FromStr<Err = String> + PartialEq> Deserialize<'de> for Overrides<C> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<C>(std::marker::PhantomData<C>);

        impl<'de, C: FromStr<Err = String> + PartialEq> Visitor<'de> for V<C> {
            type Value = Overrides<C>;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a table of chord = action")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Overrides<C>, A::Error> {
                let mut out: Vec<(C, Option<Action>)> = Vec::new();
                let mut names: Vec<String> = Vec::new();
                while let Some(Spelled { name, chord }) = map.next_key()? {
                    if let Some(i) = out.iter().position(|(c, _)| *c == chord) {
                        return Err(de::Error::custom(format!(
                            "{name:?} is the same chord as {:?}",
                            names[i]
                        )));
                    }
                    let ActionOrNone(action) = map.next_value()?;
                    out.push((chord, action));
                    names.push(name);
                }
                Ok(Overrides(out))
            }
        }

        d.deserialize_map(V(std::marker::PhantomData))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use x11::keysym::*;

    fn key(s: &str) -> KeyChord {
        KeyChord::from_str(s).unwrap()
    }

    fn exact(mods: u32) -> ModMatch {
        ModMatch::Exact(Mods(mods))
    }

    #[test]
    fn key_chords() {
        assert_eq!(
            key("Break"),
            KeyChord {
                mods: exact(0),
                key: XK_Break.into()
            }
        );
        assert_eq!(
            key("ctrl+SHIFT+Prior"),
            KeyChord {
                mods: exact(CONTROL | SHIFT),
                key: XK_Prior.into()
            }
        );
        assert_eq!(
            key("Any+Print"),
            KeyChord {
                mods: ModMatch::Any,
                key: XK_Print.into()
            }
        );
        assert_eq!(key("Super+Mod5+plus").mods, exact(MOD4 | MOD5));
    }

    #[test]
    fn letter_case_follows_shift() {
        assert_eq!(key("Ctrl+Shift+c"), key("Control+Shift+C"));
        assert_eq!(key("Ctrl+Shift+c").key, XK_C.into());
        assert_eq!(key("Alt+C").key, XK_c.into());
    }

    #[test]
    fn bad_key_chords() {
        for (s, want) in [
            ("Ctrl+", "missing key"),
            ("+", "missing key"),
            ("Ctrl+NoSuchKey", "unknown key"),
            ("Hyper+c", "unknown modifier"),
            ("Ctrl++c", "empty modifier"),
            ("Ctrl+Control+c", "given twice"),
            ("Any+Shift+c", "Any can't be combined"),
        ] {
            let err = KeyChord::from_str(s).unwrap_err();
            assert!(err.contains(want), "{s}: {err}");
        }
    }

    #[test]
    fn mouse_chords() {
        let m = MouseChord::from_str("Shift+Button4").unwrap();
        assert_eq!(
            m,
            MouseChord {
                mods: exact(SHIFT),
                button: 4
            }
        );
        assert!(!acts_on_release(m.button));
        assert!(acts_on_release(
            MouseChord::from_str("Any+Button2").unwrap().button
        ));
        for bad in ["Button0", "Button256", "Mouse1", "button1"] {
            assert!(MouseChord::from_str(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn mods() {
        assert_eq!(Mods::parse("none"), Ok(Mods::NONE));
        assert_eq!(Mods::parse("Shift+Alt"), Ok(Mods(SHIFT | MOD1)));
        assert!(Mods::parse("Any").is_err());
        assert!(Mods::parse("").is_err());
    }

    #[test]
    fn exact_beats_any_and_ignored_bits_dont_count() {
        let b = Bindings::new([
            (key("Any+Print"), Action::PrintSelection),
            (key("Shift+Print"), Action::PrintScreen),
        ]);
        let print = XK_Print.into();
        assert_eq!(b.key(print, SHIFT), Some(&Action::PrintScreen));
        assert_eq!(b.key(print, SHIFT | MOD2), Some(&Action::PrintScreen));
        assert_eq!(b.key(print, SHIFT | CONTROL), Some(&Action::PrintSelection));
        assert_eq!(b.key(print, 0), Some(&Action::PrintSelection));
        assert_eq!(b.key(XK_Break.into(), 0), None);
    }

    #[test]
    fn forced_mods_still_match_exact_mouse_chords() {
        let chord = |s: &str| MouseChord::from_str(s).unwrap();
        let b = Bindings::new([
            (chord("Ctrl+Button4"), Action::ZoomIn),
            (chord("Any+Button4"), Action::Send("up".into())),
        ]);
        assert_eq!(b.button(4, CONTROL), Some(&Action::ZoomIn));
        assert_eq!(
            b.button(4, CONTROL | SHIFT),
            Some(&Action::Send("up".into()))
        );
        assert_eq!(
            b.button_forced(4, CONTROL | SHIFT, SHIFT),
            Some(&Action::ZoomIn)
        );
        assert_eq!(
            b.button_forced(4, SHIFT, SHIFT),
            Some(&Action::Send("up".into()))
        );
    }

    #[test]
    fn exact_none_needs_no_modifiers() {
        let b = Bindings::new([(key("Break"), Action::SendBreak)]);
        assert_eq!(b.key(XK_Break.into(), 0), Some(&Action::SendBreak));
        assert_eq!(b.key(XK_Break.into(), CONTROL), None);
    }

    #[derive(serde::Deserialize)]
    struct Tables {
        keys: Overrides<KeyChord>,
    }

    fn overrides(toml: &str) -> Result<Overrides<KeyChord>, String> {
        toml::from_str::<Tables>(toml)
            .map(|t| t.keys)
            .map_err(|e| e.to_string())
    }

    #[test]
    fn merge_replaces_adds_and_unbinds() {
        let mut b = Bindings::new([
            (key("Ctrl+Shift+c"), Action::ClipboardCopy),
            (key("Ctrl+Shift+v"), Action::ClipboardPaste),
        ]);
        b.merge(
            overrides(
                r#"[keys]
                "Control+Shift+C" = "none"
                "Ctrl+Shift+v" = "selection_paste"
                "Alt+c" = "clipboard_copy"
                "Ctrl+q" = { send = "\u0011" }
                "Shift+Up" = { scroll_up = 1 }
                "Shift+Down" = { scroll_down = 2 }
                "#,
            )
            .unwrap(),
        );
        assert_eq!(b.key(XK_C.into(), CONTROL | SHIFT), None);
        assert_eq!(
            b.key(XK_V.into(), CONTROL | SHIFT),
            Some(&Action::SelectionPaste)
        );
        assert_eq!(b.key(XK_c.into(), MOD1), Some(&Action::ClipboardCopy));
        assert_eq!(
            b.key(XK_q.into(), CONTROL),
            Some(&Action::Send("\x11".into()))
        );
        assert_eq!(b.key(XK_Up.into(), SHIFT), Some(&Action::ScrollUp(1)));
        assert_eq!(b.key(XK_Down.into(), SHIFT), Some(&Action::ScrollDown(2)));
        assert_eq!(b.len(), 5);
    }

    #[test]
    fn bad_overrides() {
        for (toml, want) in [
            (
                "[keys]\n\"Ctrl+c\" = \"explode\"",
                "unknown action \"explode\"",
            ),
            (
                "[keys]\n\"Ctrl+c\" = { sned = \"x\" }",
                "unknown field `sned`",
            ),
            ("[keys]\n\"Ctrl+c\" = {}", "missing field `send`"),
            (
                "[keys]\n\"Ctrl+c\" = { scroll_up = 0 }",
                "scroll_up must be at least 1",
            ),
            (
                "[keys]\n\"Ctrl+c\" = { scroll_up = 1, send = \"x\" }",
                "one of send, scroll_up, scroll_down only",
            ),
            ("[keys]\n\"Ctrl+c\" = 3", "an action name"),
            (
                "[keys]\n\"Ctrl+c\" = \"none\"\n\"Control+c\" = \"none\"",
                "is the same chord as",
            ),
            ("[keys]\n\"Ctrl+Nope\" = \"none\"", "unknown key \"Nope\""),
        ] {
            let err = overrides(toml).err().unwrap_or_default();
            assert!(err.contains(want), "{toml:?}: {err}");
        }
    }
}
