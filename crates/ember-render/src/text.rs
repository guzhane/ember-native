//! Figtree glyph atlas. Glyphs are rasterised with fontdue at the exact device pixel size
//! and packed into one alpha texture, so text costs one batch and no per-frame raster work.

use glow::HasContext;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Weight {
    Regular = 0,
    Medium = 1,
    SemiBold = 2,
    Bold = 3,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug)]
pub struct TextStyle {
    pub weight: Weight,
    /// Font size in canvas pixels.
    pub size: f32,
    pub color: ember_core::Color,
    /// Extra advance per glyph in canvas pixels (CSS letter-spacing).
    pub tracking: f32,
}

impl TextStyle {
    pub const fn new(weight: Weight, size: f32, color: ember_core::Color) -> Self {
        TextStyle { weight, size, color, tracking: 0.0 }
    }
    pub const fn tracking(mut self, t: f32) -> Self {
        self.tracking = t;
        self
    }
    pub const fn color(mut self, c: ember_core::Color) -> Self {
        self.color = c;
        self
    }
}

macro_rules! font {
    ($f:literal) => {
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/fonts/", $f)) as &[u8]
    };
}
const FONT_DATA: [&[u8]; 6] = [
    font!("Figtree-Regular.ttf"),
    font!("Figtree-Medium.ttf"),
    font!("Figtree-SemiBold.ttf"),
    font!("Figtree-Bold.ttf"),
    // Fallbacks, tried in order for characters Figtree lacks (Greek, Cyrillic, currency,
    // arrows, ✓ ★ …): subsets of Noto Sans and Noto Sans Symbols 2 (assets/fonts/noto_license.txt).
    font!("NotoSans-Fallback.ttf"),
    font!("NotoSansSymbols2-Fallback.ttf"),
];
const FALLBACKS: std::ops::Range<usize> = 4..6;

/// Superscript glyphs drawn from the base letter: this much smaller, raised by `SUPER_RISE`
/// of the text size. Channel names use modifier letters ("FILMBOX ᴴᴰ", "TABII ᴿᴬᵂ") that
/// no UI font has.
const SUPER_SCALE: f32 = 0.62;
const SUPER_RISE: f32 = 0.33;

/// How a character is drawn.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Resolved {
    pub font: u8,
    pub idx: u16,
    /// Size factor and baseline rise (fraction of the size) for synthetic superscripts.
    pub scale: f32,
    pub rise: f32,
}

/// Normalise characters no font should draw as themselves: invisible format characters
/// vanish (None), odd spaces and hyphens become plain ones, modifier letters and
/// superscripts become (base letter, superscript).
fn normalise(c: char) -> Option<(char, bool)> {
    let sup = |b: char| Some((b, true));
    match c {
        // Zero-width space/joiners, word joiner, BOM, soft hyphen, bidi marks.
        '\u{200B}'..='\u{200F}' | '\u{2060}'..='\u{2064}' | '\u{FEFF}' | '\u{00AD}' | '\u{202A}'..='\u{202E}' => None,
        '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => Some((' ', false)),
        '\u{2010}' | '\u{2011}' => Some(('-', false)),
        '\u{02BB}' | '\u{02BD}' => Some(('\u{2018}', false)),
        '\u{02BC}' => Some(('\u{2019}', false)),
        // Modifier capitals ᴬ ᴮ ᴰ ᴱ ᴳ ᴴ ᴵ ᴶ ᴷ ᴸ ᴹ ᴺ ᴼ ᴾ ᴿ ᵀ ᵁ ᵂ.
        '\u{1D2C}' => sup('A'),
        '\u{1D2E}' => sup('B'),
        '\u{1D30}' => sup('D'),
        '\u{1D31}' => sup('E'),
        '\u{1D33}' => sup('G'),
        '\u{1D34}' => sup('H'),
        '\u{1D35}' => sup('I'),
        '\u{1D36}' => sup('J'),
        '\u{1D37}' => sup('K'),
        '\u{1D38}' => sup('L'),
        '\u{1D39}' => sup('M'),
        '\u{1D3A}' => sup('N'),
        '\u{1D3C}' => sup('O'),
        '\u{1D3E}' => sup('P'),
        '\u{1D3F}' => sup('R'),
        '\u{1D40}' => sup('T'),
        '\u{1D41}' => sup('U'),
        '\u{1D42}' => sup('W'),
        // Modifier small letters.
        '\u{1D43}' => sup('a'),
        '\u{1D47}' => sup('b'),
        '\u{1D9C}' => sup('c'),
        '\u{1D48}' => sup('d'),
        '\u{1D49}' => sup('e'),
        '\u{1DA0}' => sup('f'),
        '\u{1D4D}' => sup('g'),
        '\u{02B0}' => sup('h'),
        '\u{2071}' => sup('i'),
        '\u{02B2}' => sup('j'),
        '\u{1D4F}' => sup('k'),
        '\u{02E1}' => sup('l'),
        '\u{1D50}' => sup('m'),
        '\u{207F}' => sup('n'),
        '\u{1D52}' => sup('o'),
        '\u{1D56}' => sup('p'),
        '\u{02B3}' => sup('r'),
        '\u{02E2}' => sup('s'),
        '\u{1D57}' => sup('t'),
        '\u{1D58}' => sup('u'),
        '\u{1D5B}' => sup('v'),
        '\u{02B7}' => sup('w'),
        '\u{02E3}' => sup('x'),
        '\u{02B8}' => sup('y'),
        '\u{1DBB}' => sup('z'),
        '\u{207A}' => sup('+'),
        '\u{207B}' => sup('-'),
        '\u{207C}' => sup('='),
        '\u{207D}' => sup('('),
        '\u{207E}' => sup(')'),
        _ => Some((c, false)),
    }
}

pub(crate) const ATLAS_SIZE: i32 = 1024;

/// A rasterised glyph: atlas rect and bearing, all in device pixels.
#[derive(Clone, Copy)]
pub(crate) struct Glyph {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub xmin: i32,
    pub ymin: i32,
}

pub(crate) struct Fonts {
    fonts: Vec<fontdue::Font>,
    pub tex: glow::Texture,
    glyphs: HashMap<(u8, u16, u16), Glyph>,
    pen_x: i32,
    pen_y: i32,
    row_h: i32,
    /// Set when the atlas overflowed mid-frame; the renderer resets it and redraws.
    pub overflowed: bool,
}

impl Fonts {
    pub unsafe fn new(gl: &glow::Context) -> Self {
        let fonts = FONT_DATA
            .iter()
            .map(|d| {
                fontdue::Font::from_bytes(*d, fontdue::FontSettings::default()).expect("bundled Figtree parses")
            })
            .collect();
        let tex = gl.create_texture().expect("create atlas");
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
        let mut f = Fonts {
            fonts,
            tex,
            glyphs: HashMap::new(),
            pen_x: 1,
            pen_y: 1,
            row_h: 0,
            overflowed: false,
        };
        f.reset(gl);
        f
    }

    /// Empty the atlas (also used when the output scale changes).
    pub unsafe fn reset(&mut self, gl: &glow::Context) {
        self.glyphs.clear();
        self.pen_x = 1;
        self.pen_y = 1;
        self.row_h = 0;
        self.overflowed = false;
        let zero = vec![0u8; (ATLAS_SIZE * ATLAS_SIZE) as usize];
        gl.bind_texture(glow::TEXTURE_2D, Some(self.tex));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::ALPHA as i32,
            ATLAS_SIZE,
            ATLAS_SIZE,
            0,
            glow::ALPHA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(&zero)),
        );
    }

    pub fn font(&self, w: Weight) -> &fontdue::Font {
        &self.fonts[w as usize]
    }

    /// Which font and glyph draw `c` in weight `w`; None for characters that draw nothing
    /// and take no space. Figtree first, then the fallbacks; a character no font has gets
    /// Figtree's missing-glyph box.
    pub fn resolve(&self, w: Weight, c: char) -> Option<Resolved> {
        let (c, sup) = normalise(c)?;
        let (scale, rise) = if sup { (SUPER_SCALE, SUPER_RISE) } else { (1.0, 0.0) };
        let font = w as usize;
        let mut res = Resolved { font: font as u8, idx: self.fonts[font].lookup_glyph_index(c), scale, rise };
        if res.idx == 0 && !c.is_control() {
            for f in FALLBACKS {
                let idx = self.fonts[f].lookup_glyph_index(c);
                if idx != 0 {
                    res.font = f as u8;
                    res.idx = idx;
                    break;
                }
            }
        }
        Some(res)
    }

    /// Pen advance for `c` at `size` canvas px (unhinted, so layout is scale-independent)
    /// plus `tracking`; 0 for characters that draw nothing.
    pub fn step(&self, w: Weight, c: char, size: f32, tracking: f32) -> f32 {
        match self.resolve(w, c) {
            Some(r) => self.fonts[r.font as usize].metrics_indexed(r.idx, size * r.scale).advance_width + tracking,
            None => 0.0,
        }
    }

    /// (ascent, descent) at `size`; descent is negative.
    pub fn vmetrics(&self, w: Weight, size: f32) -> (f32, f32) {
        match self.font(w).horizontal_line_metrics(size) {
            Some(m) => (m.ascent, m.descent),
            None => (size * 0.8, -size * 0.2),
        }
    }

    /// Glyph for `c` rasterised at `dev_px` device pixels, uploading it on first use.
    pub unsafe fn glyph(&mut self, gl: &glow::Context, w: Weight, c: char, dev_px: f32) -> Option<Glyph> {
        let r = self.resolve(w, c)?;
        let rise = (r.rise * dev_px).round() as i32;
        self.glyph_indexed(gl, r, dev_px * r.scale).map(|mut g| {
            g.ymin += rise;
            g
        })
    }

    unsafe fn glyph_indexed(&mut self, gl: &glow::Context, r: Resolved, dev_px: f32) -> Option<Glyph> {
        let font = &self.fonts[r.font as usize];
        let idx = r.idx;
        let q = (dev_px * 4.0).round().clamp(1.0, 65535.0) as u16;
        let key = (r.font, idx, q);
        if let Some(g) = self.glyphs.get(&key) {
            return Some(*g);
        }
        let (m, bitmap) = font.rasterize_indexed(idx, q as f32 / 4.0);
        let (gw, gh) = (m.width as i32, m.height as i32);
        let mut g = Glyph { x: 0, y: 0, w: gw, h: gh, xmin: m.xmin, ymin: m.ymin };
        if gw > 0 && gh > 0 {
            if self.pen_x + gw + 1 > ATLAS_SIZE {
                self.pen_x = 1;
                self.pen_y += self.row_h + 1;
                self.row_h = 0;
            }
            if self.pen_y + gh + 1 > ATLAS_SIZE {
                self.overflowed = true;
                return None;
            }
            g.x = self.pen_x;
            g.y = self.pen_y;
            self.pen_x += gw + 1;
            self.row_h = self.row_h.max(gh);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.tex));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                g.x,
                g.y,
                gw,
                gh,
                glow::ALPHA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&bitmap)),
            );
        }
        self.glyphs.insert(key, g);
        Some(g)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fonts() -> Vec<fontdue::Font> {
        FONT_DATA.iter().map(|d| fontdue::Font::from_bytes(*d, fontdue::FontSettings::default()).unwrap()).collect()
    }

    #[test]
    fn every_character_in_real_data_has_a_glyph() {
        let fonts = fonts();
        // From the library and channel list (Turkish, punctuation, symbols, superscripts).
        for c in "İıĞğŞşÇçÖöÜü·–—…✓✔★₺₩€ΩαЖ→¹²³⁴ABCᴴᴰᴿᴬᵂ‘’“”½×°".chars() {
            let (b, _) = normalise(c).unwrap();
            let found = std::iter::once(0).chain(FALLBACKS).any(|f| fonts[f].lookup_glyph_index(b) != 0);
            assert!(found, "no glyph for {c:?} (U+{:04X})", c as u32);
        }
    }

    #[test]
    fn invisible_and_odd_characters_normalise() {
        assert_eq!(normalise('\u{200B}'), None);
        assert_eq!(normalise('\u{FEFF}'), None);
        assert_eq!(normalise('\u{00AD}'), None);
        assert_eq!(normalise('\u{202F}'), Some((' ', false)));
        assert_eq!(normalise('\u{2011}'), Some(('-', false)));
        assert_eq!(normalise('ᴴ'), Some(('H', true)));
        assert_eq!(normalise('ş'), Some(('ş', false)));
    }
}
