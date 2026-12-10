//! Fonts: the configured font in its four styles, and fallback fonts found
//! through fontconfig for characters it lacks. st's `xloadfont`,
//! `xloadfonts`, `xunloadfonts` and the lookup half of
//! `xmakeglyphfontspecs`.

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_double, c_int, c_long, c_void};
use std::ptr;

use x11::xft::{
    FcCharSet, FcPattern, XftCharIndex, XftDefaultSubstitute, XftFont, XftFontClose,
    XftFontOpenPattern, XftLockFace, XftTextExtentsUtf8, XftUnlockFace, XftXlfdParse,
};
use x11::xlib;
use x11::xrender::XGlyphInfo;

use crate::term::Attr;

use super::color::BadFonts;

/// fontconfig's `FcFontSet`; only ever handled by pointer.
enum FcFontSet {}

// What Xft's header gets from fontconfig, which the `x11` crate doesn't
// bind. `FcResult` and `FcBool` are C ints.
#[link(name = "fontconfig")]
unsafe extern "C" {
    fn FcInit() -> c_int;
    fn FcNameParse(name: *const c_char) -> *mut FcPattern;
    fn FcPatternDuplicate(p: *const FcPattern) -> *mut FcPattern;
    fn FcPatternDestroy(p: *mut FcPattern);
    fn FcPatternDel(p: *mut FcPattern, object: *const c_char) -> c_int;
    fn FcPatternAddDouble(p: *mut FcPattern, object: *const c_char, d: c_double) -> c_int;
    fn FcPatternAddInteger(p: *mut FcPattern, object: *const c_char, i: c_int) -> c_int;
    fn FcPatternAddBool(p: *mut FcPattern, object: *const c_char, b: c_int) -> c_int;
    fn FcPatternAddCharSet(p: *mut FcPattern, object: *const c_char, c: *const FcCharSet) -> c_int;
    fn FcPatternGetDouble(
        p: *const FcPattern,
        object: *const c_char,
        n: c_int,
        d: *mut c_double,
    ) -> c_int;
    fn FcPatternGetInteger(
        p: *const FcPattern,
        object: *const c_char,
        n: c_int,
        i: *mut c_int,
    ) -> c_int;
    fn FcPatternGetString(
        p: *const FcPattern,
        object: *const c_char,
        n: c_int,
        s: *mut *const c_char,
    ) -> c_int;
    fn FcConfigSubstitute(config: *mut c_void, p: *mut FcPattern, kind: c_int) -> c_int;
    fn FcDefaultSubstitute(p: *mut FcPattern);
    fn FcFontMatch(config: *mut c_void, p: *mut FcPattern, result: *mut c_int) -> *mut FcPattern;
    fn FcFontSort(
        config: *mut c_void,
        p: *mut FcPattern,
        trim: c_int,
        csp: *mut *mut FcCharSet,
        result: *mut c_int,
    ) -> *mut FcFontSet;
    fn FcFontSetMatch(
        config: *mut c_void,
        sets: *mut *mut FcFontSet,
        nsets: c_int,
        p: *mut FcPattern,
        result: *mut c_int,
    ) -> *mut FcPattern;
    fn FcFontSetDestroy(s: *mut FcFontSet);
    fn FcCharSetCreate() -> *mut FcCharSet;
    fn FcCharSetAddChar(fcs: *mut FcCharSet, ucs4: u32) -> c_int;
    fn FcCharSetDestroy(fcs: *mut FcCharSet);
}

const FC_PIXEL_SIZE: &CStr = c"pixelsize";
const FC_SIZE: &CStr = c"size";
const FC_SLANT: &CStr = c"slant";
const FC_WEIGHT: &CStr = c"weight";
const FC_CHARSET: &CStr = c"charset";
const FC_SCALABLE: &CStr = c"scalable";
const FC_FILE: &CStr = c"file";
const FC_INDEX: &CStr = c"index";
const FC_SLANT_ROMAN: c_int = 0;
const FC_SLANT_ITALIC: c_int = 100;
const FC_WEIGHT_BOLD: c_int = 200;
const FC_MATCH_PATTERN: c_int = 0;
const FC_RESULT_MATCH: c_int = 0;

/// The start of FreeType's `FT_FaceRec`, as far as `face_flags`: the
/// `x11` crate leaves it opaque.
#[repr(C)]
struct FtFaceHead {
    _num_faces: c_long,
    _face_index: c_long,
    face_flags: c_long,
}

const FT_FACE_FLAG_SCALABLE: c_long = 1 << 0;
const FT_FACE_FLAG_COLOR: c_long = 1 << 14;
const FT_FACE_FLAG_SVG: c_long = 1 << 16;

/// The pixel size when the font names none.
const DEFAULT_SIZE: f64 = 12.0;

/// How many characters no font has are remembered before the list starts
/// over; it only saves repeating their lookups.
const MISSING_MAX: usize = 1 << 16;

/// What the cell width is measured on: the average advance of these.
const ASCII_PRINTABLE: &str = " !\"#$%&'()*+,-./0123456789:;<=>?\
                               @ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_\
                               `abcdefghijklmnopqrstuvwxyz{|}~";

/// Sets fontconfig up. Once, before any font is loaded.
pub fn init() -> Result<(), String> {
    // SAFETY: plain call.
    if unsafe { FcInit() } == 0 {
        return Err("can't initialize fontconfig".into());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Style {
    Regular = 0,
    Italic = 1,
    Bold = 2,
    BoldItalic = 3,
}

impl Style {
    pub fn of(attr: Attr) -> Style {
        match (attr.contains(Attr::BOLD), attr.contains(Attr::ITALIC)) {
            (false, false) => Style::Regular,
            (false, true) => Style::Italic,
            (true, false) => Style::Bold,
            (true, true) => Style::BoldItalic,
        }
    }
}

/// One opened font.
struct Font {
    xft: *mut XftFont,
    /// The pattern asked for, after substitution: fallback lookups start
    /// from it.
    pattern: *mut FcPattern,
    /// Every font sorted by how well it matches `pattern`; made on the
    /// first fallback lookup.
    set: *mut FcFontSet,
    ascent: i32,
    /// Ascent plus descent.
    height: i32,
    /// Average advance of the printable ASCII characters, rounded up.
    width: i32,
    bad_slant: bool,
    bad_weight: bool,
}

/// A font fontconfig found for a character the configured one lacks.
struct Fallback {
    xft: *mut XftFont,
    style: Style,
    /// The font file and face it was opened from. Two lookups that end at
    /// the same face share one font: Xft can't be left to notice, as it
    /// opens color and bitmap fonts anew every time (#28).
    face: Face,
}

/// A font file, and the face in it.
#[derive(PartialEq, Eq, Hash)]
struct Face {
    file: CString,
    index: c_int,
}

pub struct Fonts {
    dpy: *mut xlib::Display,
    /// Indexed by `Style`.
    fonts: [Font; 4],
    /// Per style, the configured font's glyphs for ASCII, looked up as
    /// first drawn; 0 until then, or if it has none.
    ascii: [[u32; 128]; 4],
    /// One per face, so as many as there are fonts installed, at most.
    fallbacks: Vec<Fallback>,
    /// Faces refused as undrawable (e.g. COLRv1), so they aren't reopened.
    rejected: HashSet<Face>,
    /// Characters no font has, so their lookups aren't repeated, and the
    /// font whose missing glyph they're drawn with.
    missing: HashMap<(Style, char), *mut XftFont>,
    /// The pixel size in use.
    pub size: f64,
    /// The cell size, scaled by `cw_scale` and `ch_scale`.
    pub cw: u32,
    pub ch: u32,
}

impl Fonts {
    /// st's `xloadfonts`: `name` (a fontconfig pattern, or an XLFD when it
    /// starts with `-`) in its four styles, at pixel size `size` when given
    /// and above 1, else at the size the name says.
    pub fn load(
        dpy: *mut xlib::Display,
        screen: c_int,
        name: &str,
        size: Option<f64>,
        scale: (f32, f32),
    ) -> Result<Fonts, String> {
        let cant = || format!("can't open font {name}");
        let cname = CString::new(name).map_err(|_| cant())?;
        // SAFETY: `cname` is NUL-terminated; the pattern is checked, ours
        // until destroyed below, and fontconfig copies what it keeps.
        unsafe {
            let pattern = if name.starts_with('-') {
                XftXlfdParse(cname.as_ptr(), xlib::False, xlib::False)
            } else {
                FcNameParse(cname.as_ptr())
            };
            if pattern.is_null() {
                return Err(cant());
            }
            let fonts = Fonts::load_pattern(dpy, screen, pattern, size, scale);
            FcPatternDestroy(pattern);
            fonts.ok_or_else(cant)
        }
    }

    /// # Safety
    /// `pattern` is a valid pattern; it's changed but not freed.
    unsafe fn load_pattern(
        dpy: *mut xlib::Display,
        screen: c_int,
        pattern: *mut FcPattern,
        size: Option<f64>,
        (cw_scale, ch_scale): (f32, f32),
    ) -> Option<Fonts> {
        // SAFETY: `pattern` is valid, per this function's contract; the
        // fonts opened are owned by the `Fonts` returned, or closed.
        unsafe {
            let mut pixel_size = 0.0;
            let mut from_points = false;
            match size.filter(|&s| s > 1.0) {
                Some(s) => {
                    FcPatternDel(pattern, FC_PIXEL_SIZE.as_ptr());
                    FcPatternDel(pattern, FC_SIZE.as_ptr());
                    FcPatternAddDouble(pattern, FC_PIXEL_SIZE.as_ptr(), s);
                    pixel_size = s;
                }
                None => {
                    let mut v = 0.0;
                    if FcPatternGetDouble(pattern, FC_PIXEL_SIZE.as_ptr(), 0, &mut v)
                        == FC_RESULT_MATCH
                    {
                        pixel_size = v;
                    } else if FcPatternGetDouble(pattern, FC_SIZE.as_ptr(), 0, &mut v)
                        == FC_RESULT_MATCH
                    {
                        // Points: the pixel size is what the match comes out at.
                        from_points = true;
                    } else {
                        FcPatternAddDouble(pattern, FC_PIXEL_SIZE.as_ptr(), DEFAULT_SIZE);
                        pixel_size = DEFAULT_SIZE;
                    }
                }
            }

            let regular = Font::open(dpy, screen, pattern)?;
            if from_points {
                FcPatternGetDouble(
                    (*regular.xft).pattern,
                    FC_PIXEL_SIZE.as_ptr(),
                    0,
                    &mut pixel_size,
                );
            }
            let mut opened = vec![regular];
            // Each style changes the pattern the next one starts from.
            for (object, value) in [
                (FC_SLANT, FC_SLANT_ITALIC),
                (FC_WEIGHT, FC_WEIGHT_BOLD),
                (FC_SLANT, FC_SLANT_ROMAN),
            ] {
                FcPatternDel(pattern, object.as_ptr());
                FcPatternAddInteger(pattern, object.as_ptr(), value);
                match Font::open(dpy, screen, pattern) {
                    Some(font) => opened.push(font),
                    None => {
                        for font in opened {
                            font.close(dpy);
                        }
                        return None;
                    }
                }
            }
            // Opened as regular, italic, bold italic, bold.
            let [regular, italic, bold_italic, bold] =
                <[Font; 4]>::try_from(opened).unwrap_or_else(|_| unreachable!());
            let cw = (regular.width as f32 * cw_scale).ceil() as u32;
            let ch = (regular.height as f32 * ch_scale).ceil() as u32;
            Some(Fonts {
                dpy,
                fonts: [regular, italic, bold, bold_italic],
                ascii: [[0; 128]; 4],
                fallbacks: Vec::new(),
                rejected: HashSet::new(),
                missing: HashMap::new(),
                size: pixel_size,
                cw: cw.max(1),
                ch: ch.max(1),
            })
        }
    }

    /// Where the baseline sits below the top of a cell in `style`.
    pub fn ascent(&self, style: Style) -> i32 {
        self.fonts[style as usize].ascent
    }

    /// Which styles fontconfig couldn't match as asked.
    pub fn bad(&self) -> BadFonts {
        let f = |s: Style| &self.fonts[s as usize];
        BadFonts {
            italic: f(Style::Italic).bad_slant,
            bold: f(Style::Bold).bad_weight,
            bold_italic: f(Style::BoldItalic).bad_slant || f(Style::BoldItalic).bad_weight,
        }
    }

    /// The font and glyph to draw `c` in `style` with: the configured
    /// font's if it has one, else a fallback's, found through fontconfig
    /// the first time. When no font has it, glyph 0, the missing glyph, of
    /// the font fontconfig ranks best for it, as st does: that's often
    /// blank (#28).
    pub fn glyph(&mut self, style: Style, c: char) -> (*mut XftFont, u32) {
        let dpy = self.dpy;
        let font_xft = self.fonts[style as usize].xft;
        let ascii = &mut self.ascii[style as usize];
        if let Some(&glyph) = ascii.get(c as usize)
            && glyph != 0
        {
            return (font_xft, glyph);
        }
        // SAFETY: every font here is open on `dpy`.
        let index = |xft| unsafe { XftCharIndex(dpy, xft, c as u32) };
        let glyph = index(font_xft);
        if glyph != 0 {
            if let Some(slot) = ascii.get_mut(c as usize) {
                *slot = glyph;
            }
            return (font_xft, glyph);
        }
        if let Some(&xft) = self.missing.get(&(style, c)) {
            return (xft, 0);
        }
        for f in self.fallbacks.iter().filter(|f| f.style == style) {
            let glyph = index(f.xft);
            if glyph != 0 {
                return (f.xft, glyph);
            }
        }
        // SAFETY: `font`'s pattern and set are valid or null, as created;
        // the match is ours and handed to `open_fallback`.
        let matched = unsafe { self.fonts[style as usize].find_fallback(c) };
        let xft = matched
            .and_then(|m| unsafe { self.open_fallback(style, m) })
            .unwrap_or(font_xft);
        let glyph = index(xft);
        if glyph != 0 {
            return (xft, glyph);
        }
        if self.missing.len() >= MISSING_MAX {
            self.missing.clear();
        }
        self.missing.insert((style, c), xft);
        (xft, 0)
    }

    /// Opens `matched` as a fallback for `style`, taking ownership of it,
    /// or finds it already open. `None` if its face is rejected, if Xft
    /// can't draw it, or if opening fails.
    ///
    /// # Safety
    /// `matched` is a valid pattern owned by the caller.
    unsafe fn open_fallback(
        &mut self,
        style: Style,
        matched: *mut FcPattern,
    ) -> Option<*mut XftFont> {
        // SAFETY: per the contract; `matched` is freed here or owned by `xft`.
        unsafe {
            let face = Face::of(matched);
            let open = face.as_ref().and_then(|face| {
                (self.fallbacks.iter())
                    .find(|f| f.style == style && f.face == *face)
                    .map(|f| f.xft)
            });
            let face = match face {
                Some(face) if open.is_none() && !self.rejected.contains(&face) => face,
                _ => {
                    FcPatternDestroy(matched);
                    return open;
                }
            };
            let xft = XftFontOpenPattern(self.dpy, matched);
            if xft.is_null() {
                FcPatternDestroy(matched);
                return None;
            }
            if !drawable(xft) {
                eprintln!(
                    "rsterm: skipping color font with outlines ({})",
                    face.file.to_string_lossy()
                );
                XftFontClose(self.dpy, xft);
                self.rejected.insert(face);
                return None;
            }
            self.fallbacks.push(Fallback { xft, style, face });
            Some(xft)
        }
    }
}

/// Whether Xft can draw `xft`'s glyphs without the server rejecting
/// them. Xft keeps a color font's glyphs as ARGB, but FreeType only makes
/// ARGB from bitmap strikes and COLRv0 layers: any other glyph with an
/// outline, which is every glyph of a COLRv1 font, comes out as 8-bit
/// coverage, which Xft sends as it is, and the server fails with
/// BadLength, killing us (#30). SVG fonts Xft draws as plain outlines.
///
/// # Safety
/// `xft` is open.
unsafe fn drawable(xft: *mut XftFont) -> bool {
    // SAFETY: per the contract; the face is Xft's, locked while read,
    // and `FT_FaceRec` starts as `FtFaceHead` says in every FreeType.
    unsafe {
        let face = XftLockFace(xft).cast::<FtFaceHead>();
        if face.is_null() {
            // Then Xft can't load glyphs from it at all, and draws none.
            return true;
        }
        let flags = (*face).face_flags;
        XftUnlockFace(xft);
        let has = |flag| flags & flag != 0;
        !(has(FT_FACE_FLAG_COLOR) && has(FT_FACE_FLAG_SCALABLE) && !has(FT_FACE_FLAG_SVG))
    }
}

impl Face {
    /// The face a font pattern names. `None` if it names no file, which
    /// the fonts fontconfig lists all do.
    ///
    /// # Safety
    /// `pattern` is valid.
    unsafe fn of(pattern: *const FcPattern) -> Option<Face> {
        // SAFETY: per the contract; the string is the pattern's, and
        // copied before it's gone.
        unsafe {
            let mut file = ptr::null();
            if FcPatternGetString(pattern, FC_FILE.as_ptr(), 0, &mut file) != FC_RESULT_MATCH {
                return None;
            }
            let mut index = 0;
            FcPatternGetInteger(pattern, FC_INDEX.as_ptr(), 0, &mut index);
            Some(Face {
                file: CStr::from_ptr(file).to_owned(),
                index,
            })
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for f in self.fallbacks.drain(..) {
            // SAFETY: opened on `self.dpy`, which is still open, and not
            // used again.
            unsafe { XftFontClose(self.dpy, f.xft) };
        }
        for font in &mut self.fonts {
            std::mem::replace(font, Font::NONE).close(self.dpy);
        }
    }
}

impl Font {
    /// Stands in for a font that's been closed.
    const NONE: Font = Font {
        xft: ptr::null_mut(),
        pattern: ptr::null_mut(),
        set: ptr::null_mut(),
        ascent: 0,
        height: 0,
        width: 0,
        bad_slant: false,
        bad_weight: false,
    };

    /// st's `xloadfont`: the best match for `pattern`, which isn't freed.
    /// Substitution is done here rather than by `XftFontMatch` so the
    /// substituted pattern can be kept for fallback lookups.
    ///
    /// # Safety
    /// `pattern` is valid and `dpy` open.
    unsafe fn open(
        dpy: *mut xlib::Display,
        screen: c_int,
        pattern: *mut FcPattern,
    ) -> Option<Font> {
        // SAFETY: per the contract; everything made here is freed on
        // failure or owned by the `Font` returned.
        unsafe {
            let configured = FcPatternDuplicate(pattern);
            if configured.is_null() {
                return None;
            }
            FcConfigSubstitute(ptr::null_mut(), configured, FC_MATCH_PATTERN);
            XftDefaultSubstitute(dpy, screen, configured);
            let mut result = 0;
            let matched = FcFontMatch(ptr::null_mut(), configured, &mut result);
            if matched.is_null() {
                FcPatternDestroy(configured);
                return None;
            }
            // On success the font owns `matched`.
            let xft = XftFontOpenPattern(dpy, matched);
            if xft.is_null() {
                FcPatternDestroy(configured);
                FcPatternDestroy(matched);
                return None;
            }
            if !drawable(xft) {
                eprintln!(
                    "rsterm: Xft can't draw color fonts with outlines, like COLR emoji fonts"
                );
                XftFontClose(dpy, xft);
                FcPatternDestroy(configured);
                return None;
            }

            let get = |p: *const FcPattern, object: &CStr| {
                let mut v = 0;
                (FcPatternGetInteger(p, object.as_ptr(), 0, &mut v) == FC_RESULT_MATCH).then_some(v)
            };
            let got = |object: &CStr| get((*xft).pattern, object);
            // fontconfig hands back the nearest font when none has the
            // slant or weight asked for; remember, to show it another way.
            let bad_slant = get(pattern, FC_SLANT)
                .is_some_and(|want| got(FC_SLANT).is_none_or(|have| have < want));
            let bad_weight =
                get(pattern, FC_WEIGHT).is_some_and(|want| got(FC_WEIGHT) != Some(want));
            if bad_slant {
                eprintln!("rsterm: font slant does not match");
            }
            if bad_weight {
                eprintln!("rsterm: font weight does not match");
            }

            let mut extents: XGlyphInfo = std::mem::zeroed();
            XftTextExtentsUtf8(
                dpy,
                xft,
                ASCII_PRINTABLE.as_ptr(),
                ASCII_PRINTABLE.len() as c_int,
                &mut extents,
            );
            let n = ASCII_PRINTABLE.len() as i32;
            Some(Font {
                xft,
                pattern: configured,
                set: ptr::null_mut(),
                ascent: (*xft).ascent,
                height: (*xft).ascent + (*xft).descent,
                width: (i32::from(extents.xOff) + n - 1) / n,
                bad_slant,
                bad_weight,
            })
        }
    }

    /// The pattern of the font fontconfig ranks best for `c`, starting
    /// from this font's pattern; the caller's to free. `None` if there's
    /// none at all.
    ///
    /// # Safety
    /// This font is open.
    unsafe fn find_fallback(&mut self, c: char) -> Option<*mut FcPattern> {
        // SAFETY: `self.pattern` is valid; what's made here is freed here,
        // except the match, which is returned.
        unsafe {
            let mut result = 0;
            if self.set.is_null() {
                self.set = FcFontSort(
                    ptr::null_mut(),
                    self.pattern,
                    1,
                    ptr::null_mut(),
                    &mut result,
                );
            }
            if self.set.is_null() {
                return None;
            }
            let pattern = FcPatternDuplicate(self.pattern);
            let charset = FcCharSetCreate();
            if pattern.is_null() || charset.is_null() {
                if !pattern.is_null() {
                    FcPatternDestroy(pattern);
                }
                if !charset.is_null() {
                    FcCharSetDestroy(charset);
                }
                return None;
            }
            FcCharSetAddChar(charset, c as u32);
            FcPatternAddCharSet(pattern, FC_CHARSET.as_ptr(), charset);
            FcPatternAddBool(pattern, FC_SCALABLE.as_ptr(), 1);
            FcConfigSubstitute(ptr::null_mut(), pattern, FC_MATCH_PATTERN);
            FcDefaultSubstitute(pattern);
            let mut sets = [self.set];
            let matched =
                FcFontSetMatch(ptr::null_mut(), sets.as_mut_ptr(), 1, pattern, &mut result);
            FcPatternDestroy(pattern);
            FcCharSetDestroy(charset);
            (!matched.is_null()).then_some(matched)
        }
    }

    fn close(self, dpy: *mut xlib::Display) {
        if self.xft.is_null() {
            return;
        }
        // SAFETY: all three were made for this font on `dpy` and aren't
        // used again; `self` is consumed.
        unsafe {
            XftFontClose(dpy, self.xft);
            FcPatternDestroy(self.pattern);
            if !self.set.is_null() {
                FcFontSetDestroy(self.set);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::sync::{Mutex, MutexGuard};

    use super::*;

    /// Xlib and Xft share unsynchronized global state (e.g. Xft's
    /// FT_Library) without XInitThreads; serialize tests that use them.
    static XFT_LOCK: Mutex<()> = Mutex::new(());

    /// A private Xvfb and its display name, or `None` when it isn't
    /// installed.
    fn xvfb() -> Option<(std::process::Child, CString, MutexGuard<'static, ()>)> {
        let guard = XFT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let spawned = Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-nolisten",
                "tcp",
                "-screen",
                "0",
                "64x64x24",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("Xvfb not installed, skipping");
                return None;
            }
            Err(e) => panic!("can't start Xvfb: {e}"),
        };
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let display = CString::new(format!(":{}", line.trim())).unwrap();
        Some((child, display, guard))
    }

    /// #28: paging through every character there is opened a font per
    /// character no font has, and kept it, until rsterm was gigabytes.
    #[test]
    fn characters_no_font_has_open_no_fonts_each() {
        let Some((mut server, display, _lock)) = xvfb() else {
            return;
        };
        // SAFETY: the display is closed after the fonts are dropped.
        let dpy = unsafe { xlib::XOpenDisplay(display.as_ptr()) };
        assert!(!dpy.is_null(), "can't open the Xvfb display");
        init().unwrap();
        let mut fonts = Fonts::load(dpy, 0, "monospace", Some(12.0), (1.0, 1.0)).unwrap();
        // Plane 4 is unassigned: no font has any of it.
        let unassigned = || (0x40000..0x40000 + 500).filter_map(char::from_u32);
        for c in unassigned() {
            let (xft, glyph) = fonts.glyph(Style::Regular, c);
            assert_eq!(glyph, 0);
            // Drawn with the missing glyph of the font fontconfig picks,
            // as st does, not the configured font's (often a box) (#28).
            // SAFETY: the match is ours and freed here; `xft` is open.
            unsafe {
                let matched = fonts.fonts[0].find_fallback(c).unwrap();
                assert!(Face::of((*xft).pattern) == Face::of(matched), "{c:?}");
                FcPatternDestroy(matched);
            }
        }
        let opened = fonts.fallbacks.len();
        assert!(
            opened <= 2,
            "{opened} fallback fonts for characters no font has"
        );
        for c in unassigned() {
            fonts.glyph(Style::Regular, c);
        }
        assert_eq!(fonts.fallbacks.len(), opened);
        drop(fonts);
        // SAFETY: opened above, nothing on it is used again.
        unsafe { xlib::XCloseDisplay(dpy) };
        let _ = server.kill();
        let _ = server.wait();
    }

    /// #28: a face that's already open is handed back, not refused, so a
    /// character it lacks draws its missing glyph, as it did before.
    #[test]
    fn an_open_fallback_is_found_again() {
        let Some((mut server, display, _lock)) = xvfb() else {
            return;
        };
        // SAFETY: the display is closed after the fonts are dropped.
        let dpy = unsafe { xlib::XOpenDisplay(display.as_ptr()) };
        assert!(!dpy.is_null(), "can't open the Xvfb display");
        init().unwrap();
        let mut fonts = Fonts::load(dpy, 0, "monospace", Some(12.0), (1.0, 1.0)).unwrap();
        // SAFETY: the matches are ours, handed to `open_fallback`.
        let mut open = || unsafe {
            let matched = fonts.fonts[0].find_fallback('\u{40000}').unwrap();
            fonts.open_fallback(Style::Regular, matched)
        };
        let first = open().expect("opened");
        assert_eq!(open(), Some(first));
        assert_eq!(fonts.fallbacks.len(), 1);
        drop(fonts);
        // SAFETY: opened above, nothing on it is used again.
        unsafe { xlib::XCloseDisplay(dpy) };
        let _ = server.kill();
        let _ = server.wait();
    }

    #[test]
    fn color_fallback_fonts_with_outlines_are_refused() {
        #[link(name = "fontconfig")]
        unsafe extern "C" {
            fn FcPatternCreate() -> *mut FcPattern;
            fn FcPatternAddString(
                p: *mut FcPattern,
                object: *const c_char,
                s: *const c_char,
            ) -> c_int;
        }
        let Some((mut server, display, _lock)) = xvfb() else {
            return;
        };
        // SAFETY: the display is closed after the fonts are dropped.
        let dpy = unsafe { xlib::XOpenDisplay(display.as_ptr()) };
        assert!(!dpy.is_null(), "can't open the Xvfb display");
        init().unwrap();
        let mut fonts = Fonts::load(dpy, 0, "monospace", Some(12.0), (1.0, 1.0)).unwrap();
        let file = CString::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/data/colrv1.ttf"
        ))
        .unwrap();
        let make_pattern = || unsafe {
            let p = FcPatternCreate();
            assert!(!p.is_null());
            FcPatternAddString(p, FC_FILE.as_ptr(), file.as_ptr());
            FcPatternAddInteger(p, FC_INDEX.as_ptr(), 0);
            FcPatternAddDouble(p, FC_PIXEL_SIZE.as_ptr(), 12.0);
            XftDefaultSubstitute(dpy, 0, p);
            p
        };
        // Refused once, then skipped from the rejected cache without reopening.
        assert!(unsafe { fonts.open_fallback(Style::Regular, make_pattern()) }.is_none());
        assert!(fonts.fallbacks.is_empty());
        assert_eq!(fonts.rejected.len(), 1);
        assert!(unsafe { fonts.open_fallback(Style::Regular, make_pattern()) }.is_none());
        assert!(fonts.fallbacks.is_empty());
        assert_eq!(fonts.rejected.len(), 1);
        drop(fonts);
        // SAFETY: opened above, nothing on it is used again.
        unsafe { xlib::XCloseDisplay(dpy) };
        let _ = server.kill();
        let _ = server.wait();
    }
}
