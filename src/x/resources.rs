//! Colors from the X resource database (what `xrdb` loads), as st's
//! xresources patch reads them. They win over `rsterm.toml`, so a theme
//! merged with `xrdb` applies even if the config file sets colors.
//!
//! Resources are looked up as `rsterm.<key>` (class `Rsterm.<key>`), or
//! under `-n`/`-c` when those are given, so `*.color0` and `*color0` work
//! too.

use std::ffi::{CStr, CString};
use std::ptr;

use x11::xlib;

use crate::config::Colors;

/// Instance name and class to look resources up under, without `-n`/`-c`.
pub const NAME: &str = "rsterm";
pub const CLASS: &str = "Rsterm";

/// Overwrites each color in `colors` that `get` has a value for. `get`
/// takes the resource key: `color0`–`color15`, `foreground`, `background`,
/// `cursorColor` or `cursorColorReverse`.
fn apply(colors: &mut Colors, mut get: impl FnMut(&str) -> Option<String>) {
    let Colors {
        normal,
        bright,
        foreground,
        background,
        cursor,
        reverse_cursor,
    } = colors;
    let palette = normal
        .iter_mut()
        .chain(bright.iter_mut())
        .enumerate()
        .map(|(i, slot)| (format!("color{i}"), slot));
    let named = [
        ("foreground", foreground),
        ("background", background),
        ("cursorColor", cursor),
        ("cursorColorReverse", reverse_cursor),
    ]
    .map(|(key, slot)| (key.to_string(), slot));
    for (key, slot) in palette.chain(named) {
        if let Some(value) = get(&key) {
            *slot = value;
        }
    }
}

/// Applies the display's `RESOURCE_MANAGER` colors to `colors`. Nothing
/// changes if no resources are loaded.
pub fn load_colors(dpy: *mut xlib::Display, name: &str, class: &str, colors: &mut Colors) {
    // SAFETY: the resource string belongs to the display and is only read;
    // the database is created and destroyed here, and values are copied
    // out before that.
    unsafe {
        let resources = xlib::XResourceManagerString(dpy);
        if resources.is_null() {
            return;
        }
        xlib::XrmInitialize();
        let db = xlib::XrmGetStringDatabase(resources);
        if db.is_null() {
            return;
        }
        apply(colors, |key| {
            let full_name = CString::new(format!("{name}.{key}")).ok()?;
            let full_class = CString::new(format!("{class}.{key}")).ok()?;
            let mut kind = ptr::null_mut();
            let mut value = xlib::XrmValue {
                size: 0,
                addr: ptr::null_mut(),
            };
            let found = xlib::XrmGetResource(
                db,
                full_name.as_ptr(),
                full_class.as_ptr(),
                &mut kind,
                &mut value,
            );
            if found == 0 || value.addr.is_null() {
                return None;
            }
            // Xrm keeps trailing blanks, which the color parser rejects.
            let value = CStr::from_ptr(value.addr).to_string_lossy();
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_owned())
        });
        xlib::XrmDestroyDatabase(db);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn resources_override_only_what_they_set() {
        let set: HashMap<&str, &str> = [
            ("color0", "#000001"),
            ("color9", "#ff0009"),
            ("color15", "#ffffff"),
            ("foreground", "#aaaaaa"),
            ("background", "#111111"),
            ("cursorColor", "#cc0000"),
            ("cursorColorReverse", "#00cc00"),
            ("color16", "ignored"),
        ]
        .into();
        let mut c = Colors::default();
        apply(&mut c, |key| set.get(key).map(|v| v.to_string()));
        let d = Colors::default();
        assert_eq!(c.normal[0], "#000001");
        assert_eq!(c.normal[1..], d.normal[1..]);
        assert_eq!(c.bright[1], "#ff0009");
        assert_eq!(c.bright[7], "#ffffff");
        assert_eq!(c.bright[0], d.bright[0]);
        assert_eq!(c.foreground, "#aaaaaa");
        assert_eq!(c.background, "#111111");
        assert_eq!(c.cursor, "#cc0000");
        assert_eq!(c.reverse_cursor, "#00cc00");
    }

    #[test]
    fn no_resources_no_change() {
        let mut c = Colors::default();
        apply(&mut c, |_| None);
        assert_eq!(c, Colors::default());
    }
}
