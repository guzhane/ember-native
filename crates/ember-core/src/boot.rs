//! The boot logo and its loading dots, shared by `ember-splash` (CPU, KMS dumb buffer) and
//! the app's loading state (GL), so the handoff between the two reads as one animation:
//! same geometry on the 1920x1080 canvas, same colours, and a phase taken from
//! `CLOCK_MONOTONIC`, which both processes share.

use crate::color::{tokens, Color};
use crate::geom::Rect;

/// Logo edge in canvas pixels. The PNG (`assets/icons/ember_logo_224.png`) is pre-scaled to
/// exactly this from the 512 px original, so neither side resamples it.
pub const LOGO: u32 = 224;
/// Top-left of the logo on the 1920x1080 canvas: centred horizontally, its centre 40 px above
/// the screen's so logo + dots sit optically centred.
pub const LOGO_X: u32 = (1920 - LOGO) / 2;
pub const LOGO_Y: u32 = (1080 - LOGO) / 2 - 40;
/// Three dots under the logo.
pub const DOTS: usize = 3;
pub const DOT_D: f32 = 12.0;
pub const DOT_STEP: f32 = 28.0;
pub const DOT_CY: f32 = (LOGO_Y + LOGO) as f32 + 52.0;
/// One full pulse sweep, seconds.
pub const PERIOD: f64 = 1.5;
/// Dot opacity at rest and at the top of its pulse.
const LOW: f32 = 0.22;
const HIGH: f32 = 1.0;

pub const BG: Color = tokens::BASE;
pub const DOT: Color = tokens::ACCENT;

pub fn logo_rect() -> Rect {
    Rect::new(LOGO_X as f32, LOGO_Y as f32, LOGO as f32, LOGO as f32)
}

/// Dot `i`'s box on the canvas.
pub fn dot_rect(i: usize) -> Rect {
    let cx = 960.0 + (i as f32 - (DOTS as f32 - 1.0) / 2.0) * DOT_STEP;
    Rect::new(cx - DOT_D / 2.0, DOT_CY - DOT_D / 2.0, DOT_D, DOT_D)
}

/// The box all dots fit in (the splash's dirty region), with a pixel of slack for AA.
pub fn dots_rect() -> Rect {
    let a = dot_rect(0);
    let b = dot_rect(DOTS - 1);
    Rect::new(a.x - 1.0, a.y - 1.0, b.x + b.w - a.x + 2.0, a.h + 2.0)
}

/// Opacity of dot `i` at `mono_secs` (seconds of `CLOCK_MONOTONIC`): a soft wave running
/// left to right, each dot a fifth of a period behind the previous one.
pub fn dot_alpha(i: usize, mono_secs: f64) -> f32 {
    let p = (mono_secs / PERIOD - i as f64 * 0.2).rem_euclid(1.0);
    let w = 0.5 - 0.5 * (std::f64::consts::TAU * p).cos();
    LOW + (HIGH - LOW) * (w * w) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_is_centred() {
        assert_eq!(LOGO_X + LOGO / 2, 960);
        let r = dots_rect();
        assert!((r.x + r.w / 2.0 - 960.0).abs() < 0.01);
        assert!(r.y > (LOGO_Y + LOGO) as f32);
    }

    #[test]
    fn alpha_stays_in_range_and_waves() {
        for k in 0..300 {
            let t = k as f64 * 0.01;
            for i in 0..DOTS {
                let a = dot_alpha(i, t);
                assert!((LOW - 1e-6..=HIGH + 1e-6).contains(&a));
            }
        }
        assert!((dot_alpha(0, 0.0) - LOW).abs() < 1e-6);
        assert!((dot_alpha(0, PERIOD / 2.0) - HIGH).abs() < 1e-6);
        // The second dot peaks a fifth of a period later.
        assert!((dot_alpha(1, PERIOD * 0.7) - HIGH).abs() < 1e-6);
    }
}
