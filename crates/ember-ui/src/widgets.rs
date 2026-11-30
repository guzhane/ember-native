//! Shared drawing pieces, lifted from ember-app's Home (`crates/ember-app/src/draw.rs`) so
//! every screen draws the same cards, focus ring, buttons and top menu. Geometry follows
//! the approved mockup (`kodi-skin/design/index.html`) and skin.ember.

use std::time::Instant;

use ember_core::color::tokens as c;
use ember_core::{Color, Rect, Tween};
use ember_render::{Align, Fit, ImageReq, Renderer, TextStyle, Weight, CANVAS_W};

/// An embedded icon from `assets/icons/<name>.png` at a display size.
#[macro_export]
macro_rules! icon {
    ($name:literal, $w:expr, $h:expr) => {
        ember_render::ImageReq::embedded(
            $name,
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../assets/icons/",
                $name,
                ".png"
            )),
            $w,
            $h,
        )
    };
}

pub const MARGIN: f32 = 96.0;
/// Content top on page screens (below the top menu).
pub const CONTENT_TOP: f32 = 136.0;
pub const POSTER_W: f32 = 191.0;
pub const POSTER_H: f32 = 287.0;
pub const LAND_W: f32 = 340.0;
pub const LAND_H: f32 = 191.0;
pub const CARD_GAP: f32 = 28.0;
/// Focus: 1.03 scale over ~120 ms ease-out (SPEC §4).
pub const FOCUS_SCALE: f32 = 0.03;
pub const FOCUS_MS: u64 = 120;

pub const fn style(weight: Weight, size: f32, color: Color) -> TextStyle {
    TextStyle::new(weight, size, color)
}

thread_local! {
    static FOCUS_HIDDEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Draw with every widget focus state suppressed: the shell uses this for a page whose
/// focus is elsewhere (top menu, a modal on top), so only one thing looks focused (SPEC §4).
/// `focus_amount`, `focus_ring`, `poster_card` and `landscape_card` honour it; screens that
/// paint focus themselves (header pills) should check [`focus_hidden`].
pub fn with_focus_hidden<R>(f: impl FnOnce() -> R) -> R {
    let was = FOCUS_HIDDEN.with(|h| h.replace(true));
    let out = f();
    FOCUS_HIDDEN.with(|h| h.set(was));
    out
}

/// True inside [`with_focus_hidden`].
pub fn focus_hidden() -> bool {
    FOCUS_HIDDEN.with(|h| h.get())
}

/// Focus progress of `target` given the current and previous focus and the 0->1 tween
/// started at each focus move: eases the new item in and the old one out.
pub fn focus_amount<T: PartialEq>(focus: &T, prev: &T, target: &T, anim: &Tween, now: Instant) -> f32 {
    if focus_hidden() {
        return 0.0;
    }
    let t = anim.get(now);
    if focus == target {
        t
    } else if prev == target {
        1.0 - t
    } else {
        0.0
    }
}

/// The 2px amber focus ring just outside `rect`.
pub fn focus_ring(r: &mut Renderer, rect: Rect, radius: f32) {
    if focus_hidden() {
        return;
    }
    r.ring(rect.inflate(2.0), radius + 2.0, 2.0, c::FOCUS);
}

/// A 191x287 poster card with its caption below. `amount` = focus scale progress.
pub fn poster_card(
    r: &mut Renderer,
    base: Rect,
    image: &str,
    title: &str,
    watched: bool,
    amount: f32,
    focused: bool,
) {
    let focused = focused && !focus_hidden();
    let s = 1.0 + FOCUS_SCALE * amount;
    let rect = base.scaled(s);
    let radius = 10.0 * s;
    r.fill(rect, radius, c::CARD);
    let req = ImageReq::file(image, base.w as u32, base.h as u32, Fit::Cover { fx: 50, fy: 50 });
    // No image (or not downloaded yet): the title stands in; never ask for an empty path.
    if image.is_empty() || !r.image(&req, rect, radius, Color::WHITE) {
        let st = style(Weight::Regular, 18.0, c::DIM);
        r.label(rect.inflate(-16.0), title, &st, Align::Center);
    }
    if watched {
        let badge = Rect::new(rect.right() - 40.0 * s, rect.y + 10.0 * s, 30.0, 30.0);
        r.fill(badge, 15.0, c::RANK);
        r.image_in(&icon!("check", 16, 16), badge, 0.5, 0.5, Color::WHITE);
    }
    if focused {
        focus_ring(r, rect, radius);
    }
    // Captions sit on the unscaled card so text never shimmers during the focus ease.
    let st = if focused {
        style(Weight::SemiBold, 18.0, Color::WHITE)
    } else {
        style(Weight::Regular, 18.0, c::MUTED)
    };
    r.label(Rect::new(base.x, base.bottom() + 10.0, base.w, 26.0), title, &st, Align::Left);
}

/// A 16:9 card (episodes, continue watching) with an optional progress bar, no caption.
pub fn landscape_card(r: &mut Renderer, base: Rect, image: &str, progress: f32, amount: f32, focused: bool) {
    let focused = focused && !focus_hidden();
    let s = 1.0 + FOCUS_SCALE * amount;
    let rect = base.scaled(s);
    let radius = 12.0 * s;
    r.fill(rect, radius, c::CARD);
    if !image.is_empty() {
        let req = ImageReq::file(image, base.w as u32, base.h as u32, Fit::Cover { fx: 50, fy: 50 });
        r.image(&req, rect, radius, Color::WHITE);
    }
    if progress > 0.0 {
        let bar = Rect::new(rect.x, rect.bottom() - 6.0 * s, rect.w, 6.0 * s);
        r.fill_clipped(bar, rect, radius, Color::argb(0x66000000));
        r.fill_clipped(bar, rect, radius, Color::argb(0x59FFFFFF));
        let done = Rect::new(bar.x, bar.y, bar.w * progress.min(1.0), bar.h);
        r.fill_clipped(done, rect, radius, c::ACCENT);
    }
    if focused {
        focus_ring(r, rect, radius);
    }
}

/// An action / filter pill. Focused = solid white fill with dark ink (SPEC §4).
/// Returns the pill's width so callers can lay out a row. `h` is usually 52.
pub fn pill(r: &mut Renderer, x: f32, y: f32, h: f32, label: &str, focused: bool, current: bool) -> f32 {
    let focused = focused && !focus_hidden();
    let st = if focused {
        style(Weight::SemiBold, 24.0, c::INK)
    } else if current {
        style(Weight::SemiBold, 24.0, Color::WHITE)
    } else {
        style(Weight::Medium, 24.0, c::TEXT2)
    };
    let w = r.measure(label, &st).ceil() + 48.0;
    let rect = Rect::new(x, y, w, h);
    if focused {
        r.fill(rect, h / 2.0, c::PILL_ON);
    } else if current {
        r.fill(rect, h / 2.0, c::NAV_ON);
    } else {
        r.fill(rect, h / 2.0, c::BTN);
    }
    r.label(rect, label, &st, Align::Center);
    w
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Home = 0,
    Jellyfin = 1,
    Trex = 2,
    Live = 3,
}

pub const NAV_LABELS: [&str; 4] = ["Home", "Jellyfin", "Trex", "Live TV"];
/// Index of the settings gear in the top menu.
pub const NAV_GEAR: usize = 4;

/// The top menu as on Home. `focused` is the focused entry (0..=3 pages, `NAV_GEAR`),
/// `None` when focus is in the page content.
pub fn top_menu(r: &mut Renderer, current: Page, focused: Option<usize>, clock: &str) {
    let (top, h) = (52.0, 52.0);
    let mut x = 72.0;
    for (i, label) in NAV_LABELS.iter().enumerate() {
        let is_focused = focused == Some(i);
        let is_current = current as usize == i;
        let weight = if is_current { Weight::SemiBold } else { Weight::Medium };
        let color = if is_focused {
            c::INK
        } else if is_current {
            Color::WHITE
        } else {
            c::MUTED
        };
        let st = style(weight, 26.0, color);
        let w = r.measure(label, &st).ceil() + 48.0;
        let p = Rect::new(x, top, w, h);
        if is_focused {
            r.fill(p, h / 2.0, Color::WHITE);
        } else if is_current {
            r.fill(p, h / 2.0, c::NAV_ON);
        }
        r.label(p, label, &st, Align::Center);
        x += w + 14.0;
    }
    let clock_r = Rect::new(CANVAS_W - 164.0 - 300.0, top, 300.0, h);
    r.label(clock_r, clock, &style(Weight::Medium, 26.0, c::TEXT2), Align::Right);
    let gear_focused = focused == Some(NAV_GEAR);
    let p = Rect::new(CANVAS_W - MARGIN - 52.0, top, 52.0, 52.0);
    if gear_focused {
        r.fill(p, 26.0, Color::WHITE);
    }
    let tint = if gear_focused { c::INK } else { c::TEXT2 };
    r.image_in(&icon!("gear", 24, 24), p, 0.5, 0.5, tint);
}

/// Centered dim text for a screen whose real view is not built yet.
pub fn placeholder(r: &mut Renderer, text: &str) {
    let st = style(Weight::Regular, 24.0, c::DIM);
    r.label(Rect::new(0.0, 0.0, CANVAS_W, ember_render::CANVAS_H), text, &st, Align::Center);
}

/// A screen that only shows a placeholder; stands in until a module is built.
pub struct Placeholder(pub &'static str);

impl crate::Screen for Placeholder {
    fn key(&mut self, key: ember_core::Key, _now: Instant) -> crate::Outcome {
        if key == ember_core::Key::Back {
            crate::Outcome::Back
        } else {
            crate::Outcome::Ignored
        }
    }
    fn animating(&self, _now: Instant) -> bool {
        false
    }
    fn draw(&self, r: &mut Renderer, _now: Instant) {
        r.fill(Rect::new(0.0, 0.0, CANVAS_W, ember_render::CANVAS_H), 0.0, c::BASE);
        placeholder(r, &format!("{} is not built yet", self.0));
    }
}
