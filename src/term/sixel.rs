//! Sixel graphics: `ESC P P1 ; P2 ; P3 q <data> ST` paints an image in
//! bands six pixels tall. The data is decoded as it comes in, so only the
//! pixels are kept, never the string.
//!
//! In the data, `?`–`~` are six pixels in a column (bit 0 on top) in the
//! current color, `!n` repeats the next one `n` times, `$` goes back to the
//! band's left edge and `-` down to the next band. `#c` picks color
//! register `c`, and `#c;u;x;y;z` first sets it, in HLS (`u` = 1) or RGB
//! (`u` = 2). `"pan;pad;w;h` gives the image's size before any data.

/// Pixels further down are dropped; the caller crops the width.
pub(super) const MAX_SIDE: usize = 4096;

/// Color registers per image: each starts with the VT340's palette.
pub(super) const REGISTERS: usize = 256;

/// The VT340's first 16 registers, in percent, as xterm has them; the rest
/// start black.
const VT340: [[u32; 3]; 16] = [
    [0, 0, 0],
    [20, 20, 80],
    [80, 13, 13],
    [20, 80, 20],
    [80, 20, 80],
    [20, 80, 80],
    [80, 80, 20],
    [53, 53, 53],
    [26, 26, 26],
    [33, 33, 60],
    [60, 26, 26],
    [33, 60, 33],
    [60, 33, 60],
    [33, 60, 60],
    [60, 60, 33],
    [80, 80, 80],
];

/// What a sixel string came to: `width` × `height` pixels, row by row, as
/// 0xAARRGGBB with alpha 0 (the pixel is 0) or 255.
#[derive(Debug)]
pub(super) struct Decoded {
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) pixels: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Data,
    /// After `!`, `#` and `"`: their numbers.
    Repeat,
    Color,
    Raster,
}

#[derive(Debug)]
pub(super) struct Decoder {
    /// Pixels further right are dropped.
    max_width: usize,
    /// P2 = 1: pixels no sixel sets stay transparent, rather than taking
    /// register 0's color.
    transparent: bool,
    /// 0xRRGGBB.
    palette: [u32; REGISTERS],
    color: usize,
    /// Where the next sixel goes: its column, and the band's top row.
    x: usize,
    y: usize,
    /// How many times the next sixel is drawn.
    repeat: usize,
    /// The image's size so far.
    width: usize,
    height: usize,
    /// `pixels` holds rows `stride` wide, so the width can grow without
    /// moving them every time. Unset pixels are 0.
    stride: usize,
    pixels: Vec<u32>,
    state: State,
    params: [u32; 5],
    nparams: usize,
}

impl Decoder {
    /// A decoder for the data after `q`, given P2.
    pub(super) fn new(max_width: usize, p2: u32) -> Decoder {
        let mut palette = [0; REGISTERS];
        for (reg, &[r, g, b]) in palette.iter_mut().zip(&VT340) {
            *reg = rgb(r, g, b);
        }
        Decoder {
            max_width: max_width.min(MAX_SIDE),
            transparent: p2 == 1,
            palette,
            color: 0,
            x: 0,
            y: 0,
            repeat: 1,
            width: 0,
            height: 0,
            stride: 0,
            pixels: Vec::new(),
            state: State::Data,
            params: [0; 5],
            nparams: 0,
        }
    }

    pub(super) fn push(&mut self, b: u8) {
        if self.state != State::Data {
            match b {
                b'0'..=b'9' => {
                    if let Some(p) = self.params.get_mut(self.nparams - 1) {
                        *p = p.saturating_mul(10).saturating_add((b - b'0').into());
                    }
                    return;
                }
                b';' => {
                    self.nparams += 1;
                    return;
                }
                _ => self.end_command(),
            }
        }
        match b {
            b'?'..=b'~' => {
                let n = std::mem::replace(&mut self.repeat, 1);
                self.draw(b - b'?', n);
            }
            b'$' => self.x = 0,
            b'-' => {
                self.x = 0;
                self.y = self.y.saturating_add(6);
            }
            b'!' => self.begin(State::Repeat),
            b'#' => self.begin(State::Color),
            b'"' => self.begin(State::Raster),
            // Line breaks and other junk.
            _ => {}
        }
    }

    /// The image, or `None` if nothing was drawn.
    pub(super) fn finish(mut self) -> Option<Decoded> {
        if self.state != State::Data {
            self.end_command();
        }
        let (w, h) = (self.width, self.height);
        if w == 0 || h == 0 {
            return None;
        }
        self.grow(w, h);
        let stride = self.stride;
        let mut pixels = self.pixels;
        if stride != w {
            for y in 1..h {
                pixels.copy_within(y * stride..y * stride + w, y * w);
            }
        }
        pixels.truncate(w * h);
        pixels.shrink_to_fit();
        if !self.transparent {
            let bg = 0xff00_0000 | self.palette[0];
            for p in pixels.iter_mut().filter(|p| **p == 0) {
                *p = bg;
            }
        }
        Some(Decoded {
            width: w,
            height: h,
            pixels,
        })
    }

    fn begin(&mut self, state: State) {
        self.state = state;
        self.params = [0; 5];
        self.nparams = 1;
    }

    fn end_command(&mut self) {
        let p = self.params;
        match self.state {
            State::Data => {}
            State::Repeat => self.repeat = p[0].max(1) as usize,
            State::Color => {
                let reg = p[0] as usize % REGISTERS;
                if self.nparams >= 5 {
                    let color = match p[1] {
                        1 => hls(p[2], p[3], p[4]),
                        2 => rgb(p[2], p[3], p[4]),
                        _ => self.palette[reg],
                    };
                    self.palette[reg] = color;
                }
                self.color = reg;
            }
            // Only before the first sixel, as on the VT340.
            State::Raster => {
                if self.nparams >= 4 && self.width == 0 && self.height == 0 {
                    self.width = (p[2] as usize).min(self.max_width);
                    self.height = (p[3] as usize).min(MAX_SIDE);
                    self.grow(self.width, self.height);
                }
            }
        }
        self.state = State::Data;
    }

    /// `bits` (bit 0 on top) in the current color, `n` columns wide.
    fn draw(&mut self, bits: u8, n: usize) {
        let x0 = self.x;
        self.x = self.x.saturating_add(n);
        let x1 = self.x.min(self.max_width);
        if x0 >= x1 || self.y >= MAX_SIDE {
            return;
        }
        self.width = self.width.max(x1);
        if bits == 0 {
            return;
        }
        let bottom = (self.y + 8 - bits.leading_zeros() as usize).min(MAX_SIDE);
        self.grow(x1, bottom);
        self.height = self.height.max(bottom);
        let color = 0xff00_0000 | self.palette[self.color];
        for y in self.y..bottom {
            if bits & (1 << (y - self.y)) != 0 {
                let row = y * self.stride;
                self.pixels[row + x0..row + x1].fill(color);
            }
        }
    }

    /// Makes room for `w` × `h` pixels.
    fn grow(&mut self, w: usize, h: usize) {
        if w > self.stride {
            // Doubling, so an image growing a column at a time isn't
            // copied for each.
            let stride = w.max(self.stride * 2).min(self.max_width);
            let rows = self.pixels.len().checked_div(self.stride).unwrap_or(0);
            let mut pixels = vec![0; stride * rows];
            for (y, row) in self.pixels.chunks_exact(self.stride.max(1)).enumerate() {
                pixels[y * stride..][..self.stride].copy_from_slice(row);
            }
            self.pixels = pixels;
            self.stride = stride;
        }
        let len = h * self.stride;
        if self.pixels.len() < len {
            self.pixels.resize(len, 0);
        }
    }
}

/// Percentages to 0xRRGGBB.
fn rgb(r: u32, g: u32, b: u32) -> u32 {
    let c = |v: u32| (v.min(100) * 255 + 50) / 100;
    (c(r) << 16) | (c(g) << 8) | c(b)
}

/// DEC's HLS to 0xRRGGBB: hue in degrees, but with blue at 0 and red at
/// 120; lightness and saturation in percent.
fn hls(h: u32, l: u32, s: u32) -> u32 {
    let h = f64::from((h % 360 + 240) % 360);
    let l = f64::from(l.min(100)) / 100.0;
    let s = f64::from(s.min(100)) / 100.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let byte = |v: f64| ((v + m) * 255.0).round() as u32;
    (byte(r) << 16) | (byte(g) << 8) | byte(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(max_width: usize, p2: u32, data: &str) -> Option<Decoded> {
        let mut d = Decoder::new(max_width, p2);
        data.bytes().for_each(|b| d.push(b));
        d.finish()
    }

    const RED: u32 = 0xffff_0000;
    const BLACK: u32 = 0xff00_0000;

    #[test]
    fn colors() {
        assert_eq!(rgb(100, 0, 50), 0xff0080);
        // Blue at 0°, red at 120°, green at 240°.
        assert_eq!(hls(0, 50, 100), 0x0000ff);
        assert_eq!(hls(120, 50, 100), 0xff0000);
        assert_eq!(hls(240, 50, 100), 0x00ff00);
        assert_eq!(hls(0, 100, 0), 0xffffff);
        assert_eq!(hls(77, 0, 100), 0x000000);
    }

    #[test]
    fn bands_repeats_and_carriage_returns() {
        // A 3×7 image: a full band of red, then on the next band a red
        // pixel, back to the left and a green one after it.
        let img = decode(100, 1, "#1;2;100;0;0!3~-@$#2;2;0;100;0?@").unwrap();
        assert_eq!((img.width, img.height), (3, 7));
        let px = |x: usize, y: usize| img.pixels[y * 3 + x];
        for y in 0..6 {
            assert_eq!([px(0, y), px(2, y)], [RED, RED]);
        }
        assert_eq!(px(0, 6), RED);
        assert_eq!(px(1, 6), 0xff00_ff00);
        assert_eq!(px(2, 6), 0, "transparent");
    }

    #[test]
    fn background_is_register_0_unless_p2_is_1() {
        let img = decode(100, 0, "#0;2;0;0;100#1;2;100;0;0@?@").unwrap();
        assert_eq!(img.pixels, [RED, 0xff00_00ff, RED]);
        let img = decode(100, 1, "#1;2;100;0;0@?@").unwrap();
        assert_eq!(img.pixels, [RED, 0, RED]);
    }

    #[test]
    fn raster_attributes_size_the_image() {
        let img = decode(100, 0, "\"1;1;4;2#1;2;100;0;0@").unwrap();
        assert_eq!((img.width, img.height), (4, 2));
        assert_eq!(
            img.pixels,
            [RED, BLACK, BLACK, BLACK, BLACK, BLACK, BLACK, BLACK]
        );
        // But not after the data has started.
        let img = decode(100, 0, "@\"1;1;4;2").unwrap();
        assert_eq!((img.width, img.height), (1, 1));
        assert!(decode(100, 0, "#1;2;1;2;3").is_none());
    }

    #[test]
    fn cropped_to_the_maximum() {
        let img = decode(2, 1, "!5~").unwrap();
        assert_eq!((img.width, img.height), (2, 6));
        let img = decode(5000, 1, "\"1;1;9999;9999").unwrap();
        assert_eq!((img.width, img.height), (MAX_SIDE, MAX_SIDE));
        // Huge repeats and registers don't overflow.
        let img = decode(10, 1, "!99999999999999@#99999999999;2;1;1;1!4294967296@").unwrap();
        assert_eq!((img.width, img.height), (10, 1));
    }

    #[test]
    fn the_width_grows_as_rows_get_longer() {
        let img = decode(100, 1, "#1;2;100;0;0@-@@-!5@").unwrap();
        assert_eq!((img.width, img.height), (5, 13));
        let px = |x: usize, y: usize| img.pixels[y * 5 + x];
        assert_eq!([px(0, 0), px(1, 0)], [RED, 0]);
        assert_eq!([px(1, 6), px(2, 6)], [RED, 0]);
        assert_eq!(px(4, 12), RED);
    }
}
