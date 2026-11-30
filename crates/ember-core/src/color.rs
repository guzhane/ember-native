/// Straight-alpha colour stored as `0xRRGGBBAA`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Color(pub u32);

impl Color {
    pub const WHITE: Color = Color(0xFFFF_FFFF);
    pub const BLACK: Color = Color(0x0000_00FF);
    pub const TRANSPARENT: Color = Color(0);

    /// From a Kodi-style `0xAARRGGBB` literal, so tokens can be diffed against
    /// `skin.ember/colors/defaults.xml` character for character.
    pub const fn argb(v: u32) -> Self {
        Color(v.rotate_left(8))
    }

    pub const fn r(self) -> u8 {
        (self.0 >> 24) as u8
    }
    pub const fn g(self) -> u8 {
        (self.0 >> 16) as u8
    }
    pub const fn b(self) -> u8 {
        (self.0 >> 8) as u8
    }
    pub const fn a(self) -> u8 {
        self.0 as u8
    }

    /// Same colour with its alpha multiplied by `k` (0..=1).
    pub fn fade(self, k: f32) -> Self {
        let a = (self.a() as f32 * k.clamp(0.0, 1.0)).round() as u32;
        Color((self.0 & 0xFFFF_FF00) | a)
    }

    /// Premultiplied RGBA bytes, with an extra opacity factor applied.
    pub fn premul(self, opacity: f32) -> [u8; 4] {
        let a = self.a() as f32 / 255.0 * opacity.clamp(0.0, 1.0);
        let ch = |c: u8| (c as f32 * a).round() as u8;
        [
            ch(self.r()),
            ch(self.g()),
            ch(self.b()),
            (a * 255.0).round() as u8,
        ]
    }
}

/// Ember design tokens. Values are copied from `skin.ember/colors/defaults.xml` (AARRGGBB).
pub mod tokens {
    use super::Color;

    pub const BASE: Color = Color::argb(0xFF14171C);
    pub const ACCENT: Color = Color::argb(0xFFF5B83D);
    pub const FOCUS: Color = Color::argb(0xFFF5B83D);
    pub const TEXT: Color = Color::argb(0xFFF4F4F5);
    pub const TEXT2: Color = Color::argb(0xFFD4D4D8);
    pub const MUTED: Color = Color::argb(0xFFA1A1AA);
    pub const DIM: Color = Color::argb(0xFF71717A);
    pub const PLOT: Color = Color::argb(0xFFC4C4CC);
    pub const INK: Color = Color::argb(0xFF0B0B0C);
    pub const PILL_ON: Color = Color::argb(0xFFE4E4E7);
    pub const PILL: Color = Color::argb(0x12FFFFFF);
    pub const NAV_ON: Color = Color::argb(0x1FFFFFFF);
    pub const NAV_FOCUS: Color = Color::argb(0x38FFFFFF);
    pub const BTN: Color = Color::argb(0x1FFFFFFF);
    pub const BTN_FOCUS: Color = Color::argb(0x40FFFFFF);
    pub const DIM_BG: Color = Color::argb(0xD914171C);
    /// DIM_BG at ~96 %: full-screen modals that must hide the page under them (keyboard).
    pub const DIM_BG_STRONG: Color = Color::argb(0xF514171C);
    pub const CARD: Color = Color::argb(0xFF1A1A1D);
    pub const TILE: Color = Color::argb(0xFF18191C);
    pub const TAG: Color = Color::argb(0x99000000);
    pub const RANK: Color = Color::argb(0xA6000000);
    pub const BAR: Color = Color::argb(0x33FFFFFF);
    pub const BAR_BG: Color = Color::argb(0x8C000000);
    pub const PROG: Color = Color::argb(0x1FFFFFFF);
    pub const ICON: Color = Color::argb(0x66FFFFFF);
    pub const SRC: Color = Color::argb(0x52FFFFFF);
    pub const DOT: Color = Color::argb(0x47FFFFFF);
    pub const DOT_ON: Color = Color::argb(0xE6FFFFFF);
    pub const WATCHED: Color = Color::argb(0xFF8A8A93);
    pub const LIVE: Color = Color::argb(0xFFE5484D);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argb_converts_to_rgba() {
        let c = Color::argb(0xD914171C);
        assert_eq!((c.r(), c.g(), c.b(), c.a()), (0x14, 0x17, 0x1C, 0xD9));
    }

    #[test]
    fn premul_scales_channels() {
        assert_eq!(Color::argb(0x80FFFFFF).premul(1.0), [128, 128, 128, 128]);
        assert_eq!(Color::WHITE.premul(0.0), [0, 0, 0, 0]);
    }
}
