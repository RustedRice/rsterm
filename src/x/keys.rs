//! What special keys send: st's `key[]` table and `kmap`. This is terminal
//! protocol, not preference, so it's compiled in rather than configurable;
//! shortcuts in `rsterm.toml` are checked first and can override any of it.

use std::ffi::c_uint;

use x11::keysym::*;

use crate::bindings::{CONTROL, IGNORED, MOD1, MOD3, MOD4, SHIFT};
use crate::x::KeySym;

/// The modes a key's sequence depends on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyModes {
    /// DECPAM: the keypad sends application sequences.
    pub app_keypad: bool,
    /// DECCKM: the cursor keys send application sequences.
    pub app_cursor: bool,
    /// The `numlock` shortcut's state: while on, the keypad's number and
    /// operator keys type their characters even in application mode.
    pub numlock: bool,
}

struct Key {
    sym: c_uint,
    /// `None` matches any modifiers: st's `XK_ANY_MOD`.
    mods: Option<u32>,
    s: &'static [u8],
    /// Three-valued: 0 any mode, 1 only in application mode, -1 only
    /// outside it. `app_keypad` 2 is 1, but not while `numlock` is on.
    app_keypad: i8,
    app_cursor: i8,
}

const ANY: Option<u32> = None;

const fn k(
    sym: c_uint,
    mods: Option<u32>,
    s: &'static [u8],
    app_keypad: i8,
    app_cursor: i8,
) -> Key {
    Key {
        sym,
        mods,
        s,
        app_keypad,
        app_cursor,
    }
}

/// st's `kmap`: the sequence `sym` sends with X modifier `state`, or `None`
/// if it isn't a special key and types its character instead. The first
/// entry that matches wins, so exact modifiers come before `ANY`.
pub fn sequence(sym: KeySym, state: u32, modes: KeyModes) -> Option<&'static [u8]> {
    // Only X's function keys, 0xFD00-0xFFFF, are in the table.
    if sym & 0xffff < 0xfd00 {
        return None;
    }
    let side = |want: i8, on: bool| if on { want >= 0 } else { want <= 0 };
    KEYS.iter()
        .filter(|key| KeySym::from(key.sym) == sym)
        .filter(|key| key.mods.is_none_or(|m| m == state & !IGNORED))
        .filter(|key| side(key.app_keypad, modes.app_keypad))
        .filter(|key| !(modes.numlock && key.app_keypad == 2))
        .find(|key| side(key.app_cursor, modes.app_cursor))
        .map(|key| key.s)
}

#[rustfmt::skip]
static KEYS: &[Key] = &[
    k(XK_KP_Home, Some(SHIFT), b"\x1b[2J", 0, -1),
    k(XK_KP_Home, Some(SHIFT), b"\x1b[1;2H", 0, 1),
    k(XK_KP_Home, ANY, b"\x1b[H", 0, -1),
    k(XK_KP_Home, ANY, b"\x1b[1~", 0, 1),
    k(XK_KP_Up, ANY, b"\x1bOx", 1, 0),
    k(XK_KP_Up, ANY, b"\x1b[A", 0, -1),
    k(XK_KP_Up, ANY, b"\x1bOA", 0, 1),
    k(XK_KP_Down, ANY, b"\x1bOr", 1, 0),
    k(XK_KP_Down, ANY, b"\x1b[B", 0, -1),
    k(XK_KP_Down, ANY, b"\x1bOB", 0, 1),
    k(XK_KP_Left, ANY, b"\x1bOt", 1, 0),
    k(XK_KP_Left, ANY, b"\x1b[D", 0, -1),
    k(XK_KP_Left, ANY, b"\x1bOD", 0, 1),
    k(XK_KP_Right, ANY, b"\x1bOv", 1, 0),
    k(XK_KP_Right, ANY, b"\x1b[C", 0, -1),
    k(XK_KP_Right, ANY, b"\x1bOC", 0, 1),
    k(XK_KP_Prior, Some(SHIFT), b"\x1b[5;2~", 0, 0),
    k(XK_KP_Prior, ANY, b"\x1b[5~", 0, 0),
    k(XK_KP_Begin, ANY, b"\x1b[E", 0, 0),
    k(XK_KP_End, Some(CONTROL), b"\x1b[J", -1, 0),
    k(XK_KP_End, Some(CONTROL), b"\x1b[1;5F", 1, 0),
    k(XK_KP_End, Some(SHIFT), b"\x1b[K", -1, 0),
    k(XK_KP_End, Some(SHIFT), b"\x1b[1;2F", 1, 0),
    k(XK_KP_End, ANY, b"\x1b[4~", 0, 0),
    k(XK_KP_Next, Some(SHIFT), b"\x1b[6;2~", 0, 0),
    k(XK_KP_Next, ANY, b"\x1b[6~", 0, 0),
    k(XK_KP_Insert, Some(SHIFT), b"\x1b[2;2~", 1, 0),
    k(XK_KP_Insert, Some(SHIFT), b"\x1b[4l", -1, 0),
    k(XK_KP_Insert, Some(CONTROL), b"\x1b[L", -1, 0),
    k(XK_KP_Insert, Some(CONTROL), b"\x1b[2;5~", 1, 0),
    k(XK_KP_Insert, ANY, b"\x1b[4h", -1, 0),
    k(XK_KP_Insert, ANY, b"\x1b[2~", 1, 0),
    k(XK_KP_Delete, Some(CONTROL), b"\x1b[M", -1, 0),
    k(XK_KP_Delete, Some(CONTROL), b"\x1b[3;5~", 1, 0),
    k(XK_KP_Delete, Some(SHIFT), b"\x1b[2K", -1, 0),
    k(XK_KP_Delete, Some(SHIFT), b"\x1b[3;2~", 1, 0),
    k(XK_KP_Delete, ANY, b"\x1b[P", -1, 0),
    k(XK_KP_Delete, ANY, b"\x1b[3~", 1, 0),
    k(XK_KP_Multiply, ANY, b"\x1bOj", 2, 0),
    k(XK_KP_Add, ANY, b"\x1bOk", 2, 0),
    k(XK_KP_Enter, ANY, b"\x1bOM", 2, 0),
    k(XK_KP_Enter, ANY, b"\r", -1, 0),
    k(XK_KP_Subtract, ANY, b"\x1bOm", 2, 0),
    k(XK_KP_Decimal, ANY, b"\x1bOn", 2, 0),
    k(XK_KP_Divide, ANY, b"\x1bOo", 2, 0),
    k(XK_KP_0, ANY, b"\x1bOp", 2, 0),
    k(XK_KP_1, ANY, b"\x1bOq", 2, 0),
    k(XK_KP_2, ANY, b"\x1bOr", 2, 0),
    k(XK_KP_3, ANY, b"\x1bOs", 2, 0),
    k(XK_KP_4, ANY, b"\x1bOt", 2, 0),
    k(XK_KP_5, ANY, b"\x1bOu", 2, 0),
    k(XK_KP_6, ANY, b"\x1bOv", 2, 0),
    k(XK_KP_7, ANY, b"\x1bOw", 2, 0),
    k(XK_KP_8, ANY, b"\x1bOx", 2, 0),
    k(XK_KP_9, ANY, b"\x1bOy", 2, 0),
    k(XK_Up, Some(SHIFT), b"\x1b[1;2A", 0, 0),
    k(XK_Up, Some(MOD1), b"\x1b[1;3A", 0, 0),
    k(XK_Up, Some(SHIFT | MOD1), b"\x1b[1;4A", 0, 0),
    k(XK_Up, Some(CONTROL), b"\x1b[1;5A", 0, 0),
    k(XK_Up, Some(SHIFT | CONTROL), b"\x1b[1;6A", 0, 0),
    k(XK_Up, Some(CONTROL | MOD1), b"\x1b[1;7A", 0, 0),
    k(XK_Up, Some(SHIFT | CONTROL | MOD1), b"\x1b[1;8A", 0, 0),
    k(XK_Up, ANY, b"\x1b[A", 0, -1),
    k(XK_Up, ANY, b"\x1bOA", 0, 1),
    k(XK_Down, Some(SHIFT), b"\x1b[1;2B", 0, 0),
    k(XK_Down, Some(MOD1), b"\x1b[1;3B", 0, 0),
    k(XK_Down, Some(SHIFT | MOD1), b"\x1b[1;4B", 0, 0),
    k(XK_Down, Some(CONTROL), b"\x1b[1;5B", 0, 0),
    k(XK_Down, Some(SHIFT | CONTROL), b"\x1b[1;6B", 0, 0),
    k(XK_Down, Some(CONTROL | MOD1), b"\x1b[1;7B", 0, 0),
    k(XK_Down, Some(SHIFT | CONTROL | MOD1), b"\x1b[1;8B", 0, 0),
    k(XK_Down, ANY, b"\x1b[B", 0, -1),
    k(XK_Down, ANY, b"\x1bOB", 0, 1),
    k(XK_Left, Some(SHIFT), b"\x1b[1;2D", 0, 0),
    k(XK_Left, Some(MOD1), b"\x1b[1;3D", 0, 0),
    k(XK_Left, Some(SHIFT | MOD1), b"\x1b[1;4D", 0, 0),
    k(XK_Left, Some(CONTROL), b"\x1b[1;5D", 0, 0),
    k(XK_Left, Some(SHIFT | CONTROL), b"\x1b[1;6D", 0, 0),
    k(XK_Left, Some(CONTROL | MOD1), b"\x1b[1;7D", 0, 0),
    k(XK_Left, Some(SHIFT | CONTROL | MOD1), b"\x1b[1;8D", 0, 0),
    k(XK_Left, ANY, b"\x1b[D", 0, -1),
    k(XK_Left, ANY, b"\x1bOD", 0, 1),
    k(XK_Right, Some(SHIFT), b"\x1b[1;2C", 0, 0),
    k(XK_Right, Some(MOD1), b"\x1b[1;3C", 0, 0),
    k(XK_Right, Some(SHIFT | MOD1), b"\x1b[1;4C", 0, 0),
    k(XK_Right, Some(CONTROL), b"\x1b[1;5C", 0, 0),
    k(XK_Right, Some(SHIFT | CONTROL), b"\x1b[1;6C", 0, 0),
    k(XK_Right, Some(CONTROL | MOD1), b"\x1b[1;7C", 0, 0),
    k(XK_Right, Some(SHIFT | CONTROL | MOD1), b"\x1b[1;8C", 0, 0),
    k(XK_Right, ANY, b"\x1b[C", 0, -1),
    k(XK_Right, ANY, b"\x1bOC", 0, 1),
    k(XK_ISO_Left_Tab, Some(SHIFT), b"\x1b[Z", 0, 0),
    k(XK_Return, Some(MOD1), b"\x1b\r", 0, 0),
    k(XK_Return, ANY, b"\r", 0, 0),
    k(XK_Insert, Some(SHIFT), b"\x1b[4l", -1, 0),
    k(XK_Insert, Some(SHIFT), b"\x1b[2;2~", 1, 0),
    k(XK_Insert, Some(CONTROL), b"\x1b[L", -1, 0),
    k(XK_Insert, Some(CONTROL), b"\x1b[2;5~", 1, 0),
    k(XK_Insert, ANY, b"\x1b[4h", -1, 0),
    k(XK_Insert, ANY, b"\x1b[2~", 1, 0),
    k(XK_Delete, Some(CONTROL), b"\x1b[M", -1, 0),
    k(XK_Delete, Some(CONTROL), b"\x1b[3;5~", 1, 0),
    k(XK_Delete, Some(SHIFT), b"\x1b[2K", -1, 0),
    k(XK_Delete, Some(SHIFT), b"\x1b[3;2~", 1, 0),
    k(XK_Delete, ANY, b"\x1b[P", -1, 0),
    k(XK_Delete, ANY, b"\x1b[3~", 1, 0),
    k(XK_BackSpace, Some(0), b"\x7f", 0, 0),
    k(XK_BackSpace, Some(MOD1), b"\x1b\x7f", 0, 0),
    k(XK_Home, Some(SHIFT), b"\x1b[2J", 0, -1),
    k(XK_Home, Some(SHIFT), b"\x1b[1;2H", 0, 1),
    k(XK_Home, ANY, b"\x1b[H", 0, -1),
    k(XK_Home, ANY, b"\x1b[1~", 0, 1),
    k(XK_End, Some(CONTROL), b"\x1b[J", -1, 0),
    k(XK_End, Some(CONTROL), b"\x1b[1;5F", 1, 0),
    k(XK_End, Some(SHIFT), b"\x1b[K", -1, 0),
    k(XK_End, Some(SHIFT), b"\x1b[1;2F", 1, 0),
    k(XK_End, ANY, b"\x1b[4~", 0, 0),
    k(XK_Prior, Some(CONTROL), b"\x1b[5;5~", 0, 0),
    k(XK_Prior, Some(SHIFT), b"\x1b[5;2~", 0, 0),
    k(XK_Prior, ANY, b"\x1b[5~", 0, 0),
    k(XK_Next, Some(CONTROL), b"\x1b[6;5~", 0, 0),
    k(XK_Next, Some(SHIFT), b"\x1b[6;2~", 0, 0),
    k(XK_Next, ANY, b"\x1b[6~", 0, 0),
    k(XK_F1, Some(0), b"\x1bOP", 0, 0),
    k(XK_F1, Some(SHIFT), b"\x1b[1;2P", 0, 0),
    k(XK_F1, Some(CONTROL), b"\x1b[1;5P", 0, 0),
    k(XK_F1, Some(MOD4), b"\x1b[1;6P", 0, 0),
    k(XK_F1, Some(MOD1), b"\x1b[1;3P", 0, 0),
    k(XK_F1, Some(MOD3), b"\x1b[1;4P", 0, 0),
    k(XK_F2, Some(0), b"\x1bOQ", 0, 0),
    k(XK_F2, Some(SHIFT), b"\x1b[1;2Q", 0, 0),
    k(XK_F2, Some(CONTROL), b"\x1b[1;5Q", 0, 0),
    k(XK_F2, Some(MOD4), b"\x1b[1;6Q", 0, 0),
    k(XK_F2, Some(MOD1), b"\x1b[1;3Q", 0, 0),
    k(XK_F2, Some(MOD3), b"\x1b[1;4Q", 0, 0),
    k(XK_F3, Some(0), b"\x1bOR", 0, 0),
    k(XK_F3, Some(SHIFT), b"\x1b[1;2R", 0, 0),
    k(XK_F3, Some(CONTROL), b"\x1b[1;5R", 0, 0),
    k(XK_F3, Some(MOD4), b"\x1b[1;6R", 0, 0),
    k(XK_F3, Some(MOD1), b"\x1b[1;3R", 0, 0),
    k(XK_F3, Some(MOD3), b"\x1b[1;4R", 0, 0),
    k(XK_F4, Some(0), b"\x1bOS", 0, 0),
    k(XK_F4, Some(SHIFT), b"\x1b[1;2S", 0, 0),
    k(XK_F4, Some(CONTROL), b"\x1b[1;5S", 0, 0),
    k(XK_F4, Some(MOD4), b"\x1b[1;6S", 0, 0),
    k(XK_F4, Some(MOD1), b"\x1b[1;3S", 0, 0),
    k(XK_F5, Some(0), b"\x1b[15~", 0, 0),
    k(XK_F5, Some(SHIFT), b"\x1b[15;2~", 0, 0),
    k(XK_F5, Some(CONTROL), b"\x1b[15;5~", 0, 0),
    k(XK_F5, Some(MOD4), b"\x1b[15;6~", 0, 0),
    k(XK_F5, Some(MOD1), b"\x1b[15;3~", 0, 0),
    k(XK_F6, Some(0), b"\x1b[17~", 0, 0),
    k(XK_F6, Some(SHIFT), b"\x1b[17;2~", 0, 0),
    k(XK_F6, Some(CONTROL), b"\x1b[17;5~", 0, 0),
    k(XK_F6, Some(MOD4), b"\x1b[17;6~", 0, 0),
    k(XK_F6, Some(MOD1), b"\x1b[17;3~", 0, 0),
    k(XK_F7, Some(0), b"\x1b[18~", 0, 0),
    k(XK_F7, Some(SHIFT), b"\x1b[18;2~", 0, 0),
    k(XK_F7, Some(CONTROL), b"\x1b[18;5~", 0, 0),
    k(XK_F7, Some(MOD4), b"\x1b[18;6~", 0, 0),
    k(XK_F7, Some(MOD1), b"\x1b[18;3~", 0, 0),
    k(XK_F8, Some(0), b"\x1b[19~", 0, 0),
    k(XK_F8, Some(SHIFT), b"\x1b[19;2~", 0, 0),
    k(XK_F8, Some(CONTROL), b"\x1b[19;5~", 0, 0),
    k(XK_F8, Some(MOD4), b"\x1b[19;6~", 0, 0),
    k(XK_F8, Some(MOD1), b"\x1b[19;3~", 0, 0),
    k(XK_F9, Some(0), b"\x1b[20~", 0, 0),
    k(XK_F9, Some(SHIFT), b"\x1b[20;2~", 0, 0),
    k(XK_F9, Some(CONTROL), b"\x1b[20;5~", 0, 0),
    k(XK_F9, Some(MOD4), b"\x1b[20;6~", 0, 0),
    k(XK_F9, Some(MOD1), b"\x1b[20;3~", 0, 0),
    k(XK_F10, Some(0), b"\x1b[21~", 0, 0),
    k(XK_F10, Some(SHIFT), b"\x1b[21;2~", 0, 0),
    k(XK_F10, Some(CONTROL), b"\x1b[21;5~", 0, 0),
    k(XK_F10, Some(MOD4), b"\x1b[21;6~", 0, 0),
    k(XK_F10, Some(MOD1), b"\x1b[21;3~", 0, 0),
    k(XK_F11, Some(0), b"\x1b[23~", 0, 0),
    k(XK_F11, Some(SHIFT), b"\x1b[23;2~", 0, 0),
    k(XK_F11, Some(CONTROL), b"\x1b[23;5~", 0, 0),
    k(XK_F11, Some(MOD4), b"\x1b[23;6~", 0, 0),
    k(XK_F11, Some(MOD1), b"\x1b[23;3~", 0, 0),
    k(XK_F12, Some(0), b"\x1b[24~", 0, 0),
    k(XK_F12, Some(SHIFT), b"\x1b[24;2~", 0, 0),
    k(XK_F12, Some(CONTROL), b"\x1b[24;5~", 0, 0),
    k(XK_F12, Some(MOD4), b"\x1b[24;6~", 0, 0),
    k(XK_F12, Some(MOD1), b"\x1b[24;3~", 0, 0),
    k(XK_F13, Some(0), b"\x1b[1;2P", 0, 0),
    k(XK_F14, Some(0), b"\x1b[1;2Q", 0, 0),
    k(XK_F15, Some(0), b"\x1b[1;2R", 0, 0),
    k(XK_F16, Some(0), b"\x1b[1;2S", 0, 0),
    k(XK_F17, Some(0), b"\x1b[15;2~", 0, 0),
    k(XK_F18, Some(0), b"\x1b[17;2~", 0, 0),
    k(XK_F19, Some(0), b"\x1b[18;2~", 0, 0),
    k(XK_F20, Some(0), b"\x1b[19;2~", 0, 0),
    k(XK_F21, Some(0), b"\x1b[20;2~", 0, 0),
    k(XK_F22, Some(0), b"\x1b[21;2~", 0, 0),
    k(XK_F23, Some(0), b"\x1b[23;2~", 0, 0),
    k(XK_F24, Some(0), b"\x1b[24;2~", 0, 0),
    k(XK_F25, Some(0), b"\x1b[1;5P", 0, 0),
    k(XK_F26, Some(0), b"\x1b[1;5Q", 0, 0),
    k(XK_F27, Some(0), b"\x1b[1;5R", 0, 0),
    k(XK_F28, Some(0), b"\x1b[1;5S", 0, 0),
    k(XK_F29, Some(0), b"\x1b[15;5~", 0, 0),
    k(XK_F30, Some(0), b"\x1b[17;5~", 0, 0),
    k(XK_F31, Some(0), b"\x1b[18;5~", 0, 0),
    k(XK_F32, Some(0), b"\x1b[19;5~", 0, 0),
    k(XK_F33, Some(0), b"\x1b[20;5~", 0, 0),
    k(XK_F34, Some(0), b"\x1b[21;5~", 0, 0),
    k(XK_F35, Some(0), b"\x1b[23;5~", 0, 0),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::MOD2;

    fn seq(sym: c_uint, state: u32, modes: KeyModes) -> Option<&'static str> {
        sequence(sym.into(), state, modes).map(|s| std::str::from_utf8(s).unwrap())
    }

    const NORMAL: KeyModes = KeyModes {
        app_keypad: false,
        app_cursor: false,
        numlock: false,
    };

    #[test]
    fn every_entry_is_sts() {
        assert_eq!(KEYS.len(), 209);
    }

    #[test]
    fn ordinary_keys_arent_in_the_table() {
        assert_eq!(seq(XK_a, 0, NORMAL), None);
        assert_eq!(seq(XK_Escape, 0, NORMAL), None);
    }

    #[test]
    fn cursor_keys_follow_decckm() {
        assert_eq!(seq(XK_Up, 0, NORMAL), Some("\x1b[A"));
        let app = KeyModes {
            app_cursor: true,
            ..NORMAL
        };
        assert_eq!(seq(XK_Up, 0, app), Some("\x1bOA"));
        // Modifiers beat the mode.
        assert_eq!(seq(XK_Up, CONTROL, app), Some("\x1b[1;5A"));
        assert_eq!(
            seq(XK_Left, SHIFT | CONTROL | MOD1, NORMAL),
            Some("\x1b[1;8D")
        );
    }

    #[test]
    fn exact_modifiers_beat_any_and_numlock_is_ignored() {
        assert_eq!(seq(XK_Prior, CONTROL, NORMAL), Some("\x1b[5;5~"));
        assert_eq!(seq(XK_Prior, CONTROL | MOD2, NORMAL), Some("\x1b[5;5~"));
        assert_eq!(seq(XK_Prior, MOD4, NORMAL), Some("\x1b[5~"));
        assert_eq!(seq(XK_BackSpace, 0, NORMAL), Some("\x7f"));
        assert_eq!(seq(XK_BackSpace, MOD1, NORMAL), Some("\x1b\x7f"));
        // XK_NO_MOD is exact: Ctrl+BackSpace isn't in the table.
        assert_eq!(seq(XK_BackSpace, CONTROL, NORMAL), None);
        assert_eq!(seq(XK_F1, MOD3, NORMAL), Some("\x1b[1;4P"));
    }

    #[test]
    fn keypad_follows_decpam_and_numlock() {
        assert_eq!(seq(XK_KP_Enter, 0, NORMAL), Some("\r"));
        let app = KeyModes {
            app_keypad: true,
            ..NORMAL
        };
        assert_eq!(seq(XK_KP_Enter, 0, app), Some("\x1bOM"));
        assert_eq!(seq(XK_KP_1, 0, app), Some("\x1bOq"));
        // Not in the table outside application mode: types "1".
        assert_eq!(seq(XK_KP_1, 0, NORMAL), None);
        let numlock = KeyModes {
            numlock: true,
            ..app
        };
        assert_eq!(seq(XK_KP_1, 0, numlock), None);
        // Only the "2" entries give way to numlock.
        assert_eq!(seq(XK_KP_Up, 0, numlock), Some("\x1bOx"));
        assert_eq!(seq(XK_KP_Insert, 0, app), Some("\x1b[2~"));
        assert_eq!(seq(XK_KP_Insert, 0, NORMAL), Some("\x1b[4h"));
    }
}
