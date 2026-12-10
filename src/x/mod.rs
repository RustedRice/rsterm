//! The X frontend: st's `x.c`. The window, fonts, drawing, keyboard,
//! mouse and selections live in the submodules; [`run`] ties them to the
//! terminal and the tty. What's here needs no display: keysym names,
//! geometry strings and cursor names, which the config parser uses too.

mod app;
mod color;
mod draw;
mod font;
mod image;
mod keys;
mod mouse;
mod resources;
mod selection;
mod window;

pub use app::run;

use std::ffi::{CString, c_int, c_uint};
use std::sync::Mutex;

use x11::xlib;

pub type KeySym = xlib::KeySym;

/// Xlib loads its keysym database lazily and, without `XInitThreads`,
/// unlocked; this keeps concurrent lookups (tests run threaded) off it.
static KEYSYM_DB: Mutex<()> = Mutex::new(());

/// `XStringToKeysym`: `"Prior"` → `XK_Prior`. `None` for unknown names.
pub fn keysym_from_name(name: &str) -> Option<KeySym> {
    let name = CString::new(name).ok()?;
    let _db = KEYSYM_DB.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: `name` is a valid NUL-terminated string that outlives the call.
    let sym = unsafe { xlib::XStringToKeysym(name.as_ptr()) };
    (sym != 0).then_some(sym)
}

/// `XConvertCase`: the `(lower, upper)` forms of `sym`, which are both `sym`
/// for keysyms without case.
pub fn keysym_cases(sym: KeySym) -> (KeySym, KeySym) {
    let (mut lower, mut upper) = (0, 0);
    // SAFETY: both out-pointers are valid for writes.
    unsafe { xlib::XConvertCase(sym, &mut lower, &mut upper) };
    (lower, upper)
}

/// A parsed `-g` string, `[=][<cols>{xX}<rows>][{+-}<x>{+-}<y>]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Geometry {
    pub cols: Option<u32>,
    pub rows: Option<u32>,
    pub x: Option<i32>,
    pub y: Option<i32>,
    /// `-<x>`: `x` counts from the right edge of the screen.
    pub x_negative: bool,
    /// `-<y>`: `y` counts from the bottom edge.
    pub y_negative: bool,
}

/// `XParseGeometry`, which st used directly. `None` when nothing in `s`
/// parses; st silently ignored such a `-g`.
pub fn parse_geometry(s: &str) -> Option<Geometry> {
    let cs = CString::new(s).ok()?;
    let (mut x, mut y): (c_int, c_int) = (0, 0);
    let (mut w, mut h): (c_uint, c_uint) = (0, 0);
    // SAFETY: `cs` is NUL-terminated and every out-pointer is valid.
    let mask = unsafe { xlib::XParseGeometry(cs.as_ptr(), &mut x, &mut y, &mut w, &mut h) };
    if mask == 0 {
        return None;
    }
    let has = |bit: c_int| mask & bit != 0;
    Some(Geometry {
        cols: has(xlib::WidthValue).then_some(w),
        rows: has(xlib::HeightValue).then_some(h),
        x: has(xlib::XValue).then_some(x),
        y: has(xlib::YValue).then_some(y),
        x_negative: has(xlib::XNegative),
        y_negative: has(xlib::YNegative),
    })
}

/// The cursor font's shapes, in order: `XC_<name>` is twice the index.
#[rustfmt::skip]
const CURSOR_NAMES: [&str; 77] = [
    "X_cursor", "arrow", "based_arrow_down", "based_arrow_up", "boat", "bogosity",
    "bottom_left_corner", "bottom_right_corner", "bottom_side", "bottom_tee", "box_spiral",
    "center_ptr", "circle", "clock", "coffee_mug", "cross", "cross_reverse", "crosshair",
    "diamond_cross", "dot", "dotbox", "double_arrow", "draft_large", "draft_small",
    "draped_box", "exchange", "fleur", "gobbler", "gumby", "hand1", "hand2", "heart", "icon",
    "iron_cross", "left_ptr", "left_side", "left_tee", "leftbutton", "ll_angle", "lr_angle",
    "man", "middlebutton", "mouse", "pencil", "pirate", "plus", "question_arrow", "right_ptr",
    "right_side", "right_tee", "rightbutton", "rtl_logo", "sailboat", "sb_down_arrow",
    "sb_h_double_arrow", "sb_left_arrow", "sb_right_arrow", "sb_up_arrow", "sb_v_double_arrow",
    "shuttle", "sizing", "spider", "spraycan", "star", "target", "tcross", "top_left_arrow",
    "top_left_corner", "top_right_corner", "top_side", "top_tee", "trek", "ul_angle",
    "umbrella", "ur_angle", "watch", "xterm",
];

/// The cursor font shape for an `XC_` name without the prefix, such as
/// `"xterm"` for `XC_xterm`.
pub fn cursor_shape(name: &str) -> Option<c_uint> {
    let i = CURSOR_NAMES.iter().position(|&n| n == name)?;
    Some(2 * i as c_uint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keysym_names() {
        assert_eq!(
            keysym_from_name("Prior"),
            Some(x11::keysym::XK_Prior as KeySym)
        );
        assert_eq!(keysym_from_name("c"), Some(x11::keysym::XK_c as KeySym));
        assert_eq!(keysym_from_name("NoSuchKey"), None);
        assert_eq!(keysym_from_name("a\0b"), None);
    }

    #[test]
    fn keysym_case() {
        let (c, upper_c) = (x11::keysym::XK_c as KeySym, x11::keysym::XK_C as KeySym);
        assert_eq!(keysym_cases(c), (c, upper_c));
        assert_eq!(keysym_cases(upper_c), (c, upper_c));
        let prior = x11::keysym::XK_Prior as KeySym;
        assert_eq!(keysym_cases(prior), (prior, prior));
    }

    #[test]
    fn geometry() {
        assert_eq!(
            parse_geometry("100x30"),
            Some(Geometry {
                cols: Some(100),
                rows: Some(30),
                ..Geometry::default()
            })
        );
        assert_eq!(
            parse_geometry("=80x24-10+20"),
            Some(Geometry {
                cols: Some(80),
                rows: Some(24),
                x: Some(-10),
                y: Some(20),
                x_negative: true,
                y_negative: false,
            })
        );
        assert_eq!(
            parse_geometry("+5+6"),
            Some(Geometry {
                x: Some(5),
                y: Some(6),
                ..Geometry::default()
            })
        );
        assert_eq!(parse_geometry("big"), None);
        assert_eq!(parse_geometry(""), None);
    }

    #[test]
    fn cursor_names() {
        assert_eq!(cursor_shape("X_cursor"), Some(0));
        assert_eq!(cursor_shape("left_ptr"), Some(68));
        assert_eq!(cursor_shape("xterm"), Some(152));
        assert_eq!(cursor_shape("Xterm"), None);
    }
}
