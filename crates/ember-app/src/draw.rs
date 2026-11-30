//! Turns `App` state into draw calls. Geometry follows the approved mockup
//! (`kodi-skin/design/index.html`) and `skin.ember`'s Home.xml / Includes_Ember.xml.

use std::time::Instant;

use ember_core::color::tokens as c;
use ember_core::{Color, Rect};
use ember_render::{Align, Fit, ImageReq, Renderer, TextStyle, Weight, CANVAS_H, CANVAS_W};

use crate::app::*;
use crate::sample::{Item, RowKind, Source, Spot};
use ember_ui::widgets::focus_hidden;

macro_rules! icon {
    ($name:literal, $w:expr, $h:expr) => {
        ImageReq::embedded(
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

const FOCUS_SCALE: f32 = 0.03;
const SPOT_X: f32 = 420.0;
const SPOT_TOP: f32 = 176.0;

/// Spotlight backdrop area: the hero image starts 420px in and runs to the right edge.
const SPOT_BG: Rect = Rect::new(SPOT_X, 0.0, CANVAS_W - SPOT_X, CANVAS_H);

fn bg_req(s: &Spot) -> ImageReq {
    ImageReq::file(
        &s.bg,
        SPOT_BG.w as u32,
        SPOT_BG.h as u32,
        Fit::Cover { fx: 50, fy: 30 },
    )
}

fn logo_req(s: &Spot) -> ImageReq {
    ImageReq::file(&s.logo, 600, 160, Fit::Contain)
}

const fn style(weight: Weight, size: f32, color: Color) -> TextStyle {
    TextStyle::new(weight, size, color)
}

/// Home has something to show: its data, and the current spotlight's backdrop and logo are
/// decoded (or failed, or absent). The boot loading state waits for this.
pub fn home_ready(app: &App, r: &mut Renderer) -> bool {
    let Some(spot) = app.data.spots.get(app.spot) else {
        return !app.data.rows.is_empty();
    };
    let ok = |r: &mut Renderer, req: ImageReq| r.image_ready(&req) || r.image_failed(&req);
    // Both asked for before either answer is used: each call queues its decode, and the
    // logo must not wait behind Home's prefetches of the neighbouring spots.
    let bg = spot.bg.is_empty() || ok(r, bg_req(spot));
    let logo = spot.logo.is_empty() || ok(r, logo_req(spot));
    bg && logo
}

/// Home with its top menu. The other pages are ember-ui screens drawn by the shell.
pub fn draw(app: &App, r: &mut Renderer, now: Instant) {
    r.fill(Rect::new(0.0, 0.0, CANVAS_W, CANVAS_H), 0.0, c::BASE);
    home(app, r, now);
    top_menu(app, r);
}

// ---- top menu -------------------------------------------------------------------------

fn top_menu(app: &App, r: &mut Renderer) {
    let (top, h) = (52.0, 52.0);
    let mut x = 72.0;
    for (i, label) in NAV_LABELS.iter().enumerate() {
        let focused = app.focus == Focus::Nav(i) && !focus_hidden();
        let current = app.page as usize == i;
        let weight = if current {
            Weight::SemiBold
        } else {
            Weight::Medium
        };
        let color = if focused {
            c::INK
        } else if current {
            Color::WHITE
        } else {
            c::MUTED
        };
        let st = style(weight, 26.0, color);
        let w = r.measure(label, &st).ceil() + 48.0;
        let pill = Rect::new(x, top, w, h);
        if focused {
            r.fill(pill, h / 2.0, Color::WHITE);
        } else if current {
            r.fill(pill, h / 2.0, c::NAV_ON);
        }
        r.label(pill, label, &st, Align::Center);
        x += w + 14.0;
    }

    let clock = Rect::new(CANVAS_W - 164.0 - 300.0, top, 300.0, h);
    r.label(
        clock,
        app.clock(),
        &style(Weight::Medium, 26.0, c::TEXT2),
        Align::Right,
    );

    let gear_focused = app.focus == Focus::Nav(NAV_GEAR) && !focus_hidden();
    let pill = Rect::new(CANVAS_W - MARGIN - 52.0, top, 52.0, 52.0);
    if gear_focused {
        r.fill(pill, 26.0, Color::WHITE);
    }
    let tint = if gear_focused { c::INK } else { c::TEXT2 };
    r.image_in(&icon!("gear", 24, 24), pill, 0.5, 0.5, tint);
}

// ---- Home -----------------------------------------------------------------------------

fn home(app: &App, r: &mut Renderer, now: Instant) {
    let browse = app.browse.get(now);
    let fade = app.spot_fade.get(now);
    let Some(spot) = app.data.spots.get(app.spot) else {
        // No spotlight yet (first sync still running, or nothing matched): rows only.
        if app.data.rows.is_empty() {
            let st = style(Weight::Regular, 24.0, c::DIM);
            r.label(
                Rect::new(0.0, 0.0, CANVAS_W, CANVAS_H),
                "Your library is syncing…",
                &st,
                Align::Center,
            );
        }
        rows(app, r, now);
        return;
    };

    // Decode the neighbouring spots' art ahead of time, so stepping the carousel (or the
    // auto-cycle) crossfades straight into a ready backdrop and logo.
    let n = app.data.spots.len();
    for i in [(app.spot + 1) % n, (app.spot + n - 1) % n] {
        let s = &app.data.spots[i];
        if !s.bg.is_empty() {
            r.prefetch(&bg_req(s));
        }
        if !s.logo.is_empty() {
            r.prefetch(&logo_req(s));
        }
    }

    // Backdrop: crossfades when the carousel moves.
    let bg = SPOT_BG;
    if fade < 1.0 && !app.data.spots[app.spot_prev].bg.is_empty() {
        r.image(
            &bg_req(&app.data.spots[app.spot_prev]),
            bg,
            0.0,
            Color::WHITE,
        );
    }
    if !spot.bg.is_empty() {
        r.image(&bg_req(spot), bg, 0.0, Color::WHITE.fade(fade));
    }

    // Scrims (CSS .scrim-l / .scrim-b / .scrim-t).
    let b = |a: f32| c::BASE.fade(a);
    // Cover the backdrop's anti-aliased left edge, which shows as a hairline when the
    // window scale puts x=420 between device pixels.
    r.fill_clipped(
        Rect::new(SPOT_X - 2.0, 0.0, 3.0, CANVAS_H),
        Rect::new(0.0, 0.0, CANVAS_W, CANVAS_H),
        0.0,
        c::BASE,
    );
    r.gradient_h(
        bg,
        &[
            (0.0, b(1.0)),
            (0.30, b(0.85)),
            (0.60, b(0.35)),
            (0.85, b(0.0)),
            (1.0, b(0.0)),
        ],
    );
    r.gradient_v(
        Rect::new(0.0, CANVAS_H - 560.0, CANVAS_W, 560.0),
        &[
            (0.0, b(0.0)),
            (0.45, b(0.85)),
            (0.75, b(1.0)),
            (1.0, b(1.0)),
        ],
    );
    // Rows scrolled up: dim the backdrop under them.
    r.fill(
        Rect::new(0.0, 0.0, CANVAS_W, CANVAS_H),
        0.0,
        c::DIM_BG.fade(browse),
    );
    r.gradient_v(
        Rect::new(0.0, 0.0, CANVAS_W, 220.0),
        &[(0.0, b(0.70)), (1.0, b(0.0))],
    );

    // Spotlight text and dots fade and lift away while browsing the rows.
    if browse < 1.0 {
        r.set_opacity(1.0 - browse);
        r.set_offset(0.0, -120.0 * browse);
        spotlight(r, spot, fade, app.hint.get(now));
        dots(app, r);
        r.set_opacity(1.0);
        r.set_offset(0.0, 0.0);
    }

    rows(app, r, now);
}

fn spotlight(r: &mut Renderer, spot: &Spot, fade: f32, hint: f32) {
    let x = MARGIN;

    let label = style(Weight::SemiBold, 19.0, Color::WHITE).tracking(2.5);
    r.label(
        Rect::new(x, SPOT_TOP, 400.0, 34.0),
        "SPOTLIGHT",
        &label,
        Align::Left,
    );

    // Clearlogo, bottom-left in its box; the plain title stands in only if there is none.
    let logo_box = Rect::new(x, SPOT_TOP + 56.0, 600.0, 160.0);
    let logo = logo_req(spot);
    let drawn = !spot.logo.is_empty()
        && r.image_in(&logo, logo_box, 0.0, 1.0, Color::WHITE.fade(fade))
            .is_some();
    if !drawn && (spot.logo.is_empty() || r.image_failed(&logo)) {
        let title = style(Weight::Bold, 64.0, Color::WHITE);
        r.label(
            Rect::new(x, SPOT_TOP + 136.0, 860.0, 80.0),
            &spot.title,
            &title,
            Align::Left,
        );
    }

    meta(r, spot, x, SPOT_TOP + 238.0);

    let plot = style(Weight::Regular, 24.0, c::PLOT);
    r.paragraph(
        Rect::new(x, SPOT_TOP + 336.0, 860.0, 70.0),
        &spot.plot,
        &plot,
        35.0,
        2,
    );

    if hint > 0.0 {
        let y = SPOT_TOP + 432.0;
        r.image_in(
            &icon!("key_ok", 40, 26),
            Rect::new(x, y, 40.0, 26.0),
            0.0,
            0.5,
            Color::WHITE.fade(hint),
        );
        let st = style(Weight::Regular, 19.0, c::DIM.fade(hint));
        r.label(
            Rect::new(x + 52.0, y, 400.0, 26.0),
            "Details & play",
            &st,
            Align::Left,
        );
    }
}

/// Two-line meta row (skin `EmberMeta`): "year · runtime · genre" + ratings, then the
/// source icon + file info. With no file info the source icon closes line 1 (SPEC §5.5).
fn meta(r: &mut Renderer, spot: &Spot, left: f32, top: f32) {
    let line = |x: f32, y: f32| Rect::new(x, y, CANVAS_W, 34.0);
    let mut x = left;
    x += r.label(
        line(x, top),
        &spot.meta,
        &style(Weight::Regular, 24.0, c::TEXT2),
        Align::Left,
    ) + 24.0;

    let value = style(Weight::SemiBold, 24.0, Color::WHITE);
    let ratings = [
        (icon!("rt_imdb", 46, 24), 46.0, spot.imdb.as_str()),
        (icon!("rt_tomato", 24, 24), 24.0, spot.rt.as_str()),
        (icon!("rt_popcorn", 24, 24), 24.0, spot.aud.as_str()),
    ];
    for (req, w, text) in ratings {
        if text.is_empty() {
            continue;
        }
        r.image_in(&req, Rect::new(x, top + 5.0, w, 24.0), 0.0, 0.5, c::ICON);
        x += w + 6.0;
        x += r.label(line(x, top), text, &value, Align::Left) + 16.0;
    }

    let src = match spot.source {
        Source::Jellyfin => icon!("src_jf", 22, 22),
        Source::Trex => icon!("src_trex", 22, 22),
    };
    if spot.fileinfo.is_empty() {
        r.image_in(&src, Rect::new(x, top + 6.0, 22.0, 22.0), 0.0, 0.5, c::SRC);
    } else {
        let y = top + 42.0;
        r.image_in(&src, Rect::new(left, y + 6.0, 22.0, 22.0), 0.0, 0.5, c::SRC);
        let st = style(Weight::Regular, 24.0, c::DIM);
        r.label(
            line(left + 22.0 + 14.0, y),
            &spot.fileinfo,
            &st,
            Align::Left,
        );
    }
}

fn dots(app: &App, r: &mut Renderer) {
    let n = app.data.spots.len();
    let (gap, off, on) = (10.0, 8.0, 26.0);
    let total = on + (n as f32 - 1.0) * (off + gap);
    let mut x = ((CANVAS_W - total) * 0.5).round();
    for i in 0..n {
        let (w, color) = if i == app.spot {
            (on, c::DOT_ON)
        } else {
            (off, c::DOT)
        };
        r.fill(Rect::new(x, 712.0, w, 8.0), 4.0, color);
        x += w + gap;
    }
}

// ---- rows -----------------------------------------------------------------------------

/// How far `target` is into its focus scale-up (1 = fully focused).
fn focus_amount(app: &App, target: Focus, now: Instant) -> f32 {
    if focus_hidden() {
        return 0.0;
    }
    let t = app.focus_anim.get(now);
    if app.focus == target {
        t
    } else if app.prev_focus == target {
        1.0 - t
    } else {
        0.0
    }
}

fn rows(app: &App, r: &mut Renderer, now: Instant) {
    let slide = app.rows_slide.get(now);
    let scroll = app.rows_scroll.get(now);
    // The stack clips at its own top edge, so scrolled-off rows never run under the menu.
    // A little headroom keeps the focus ring of the top row's cards whole. The left edge
    // clips where the skin's lists do (x = 72), so a scrolled row never shows a sliver of
    // the previous card in the margin.
    r.set_clip(Some(Rect::new(
        72.0,
        slide - 8.0,
        CANVAS_W - 72.0,
        CANVAS_H,
    )));

    for (ri, row) in app.data.rows.iter().enumerate() {
        let y = slide - scroll + app.row_top(ri);
        let h = app.row_height(ri);
        if y > CANVAS_H || y + h < slide - 8.0 {
            continue;
        }
        let title = style(Weight::SemiBold, 26.0, c::TEXT);
        r.label(
            Rect::new(MARGIN, y, 1200.0, 34.0),
            &row.title,
            &title,
            Align::Left,
        );

        let (cw, ch) = app.card_size(ri);
        let sx = app.row_scroll[ri].get(now);
        let top = y + ROW_HEAD;
        let mut focused_card = None;
        for (ci, item) in row.items.iter().enumerate() {
            let x = MARGIN + ci as f32 * (cw + CARD_GAP) - sx;
            if x > CANVAS_W || x + cw < 0.0 {
                continue;
            }
            let target = Focus::Item { row: ri, col: ci };
            if app.focus == target && !focus_hidden() {
                // Drawn last so its scaled edge sits over its neighbours.
                focused_card = Some((x, item));
                continue;
            }
            card(
                r,
                row.kind,
                item,
                Rect::new(x, top, cw, ch),
                focus_amount(app, target, now),
                false,
            );
        }

        // Right-edge fade over a card that peeks past the margin.
        let content_w = row.items.len() as f32 * (cw + CARD_GAP) - CARD_GAP;
        if content_w - sx > CANVAS_W - MARGIN + 1.0 {
            let fade = Rect::new(CANVAS_W - 104.0, top - 8.0, 104.0, h - ROW_HEAD + 8.0);
            r.gradient_h(fade, &[(0.0, c::BASE.fade(0.0)), (1.0, c::BASE)]);
        }

        if let Some((x, item)) = focused_card {
            let amount = focus_amount(app, app.focus, now);
            card(r, row.kind, item, Rect::new(x, top, cw, ch), amount, true);
        }
    }
    r.set_clip(None);
}

/// One card plus its caption. `amount` is the focus scale progress; `focused` adds the ring
/// and the bright caption.
fn card(r: &mut Renderer, kind: RowKind, item: &Item, base: Rect, amount: f32, focused: bool) {
    let s = 1.0 + FOCUS_SCALE * amount;
    let rect = base.scaled(s);
    let radius = if kind == RowKind::Landscape {
        12.0
    } else {
        10.0
    } * s;

    r.fill(rect, radius, c::CARD);
    let req = ImageReq::file(
        &item.image,
        base.w as u32,
        base.h as u32,
        Fit::Cover { fx: 50, fy: 50 },
    );
    let has_image = !item.image.is_empty() && r.image(&req, rect, radius, Color::WHITE);

    match kind {
        RowKind::Landscape => {
            if item.progress > 0.0 {
                // Progress bar flush with the card's rounded bottom edge.
                let bar = Rect::new(rect.x, rect.bottom() - 6.0 * s, rect.w, 6.0 * s);
                r.fill_clipped(bar, rect, radius, Color::argb(0x66000000));
                r.fill_clipped(bar, rect, radius, Color::argb(0x59FFFFFF));
                let done = Rect::new(bar.x, bar.y, bar.w * item.progress.min(1.0), bar.h);
                r.fill_clipped(done, rect, radius, c::ACCENT);
            }
        }
        RowKind::Poster => {
            if !has_image {
                // Missing or still-loading poster: the title, dim and centred.
                let st = style(Weight::Regular, 18.0, c::DIM);
                r.label(rect.inflate(-16.0), &item.title, &st, Align::Center);
            }
            if item.watched {
                let badge = Rect::new(rect.x + 151.0 * s, rect.y + 10.0 * s, 30.0, 30.0);
                r.fill(badge, 15.0, c::RANK);
                r.image_in(&icon!("check", 16, 16), badge, 0.5, 0.5, Color::WHITE);
            }
            if let Some(n) = item.rank {
                // Same tag as the Trex page's Trending row (skin `EmberRankTag`).
                let text = format!("#{n}");
                let st = style(Weight::Bold, 15.0, Color::WHITE);
                let w = r.measure(&text, &st).ceil() + 18.0;
                let tag = Rect::new(rect.x + 10.0 * s, rect.y + 10.0 * s, w, 28.0);
                r.fill(tag, 4.0, c::RANK);
                r.label(tag, &text, &st, Align::Center);
            }
        }
    }

    if focused {
        r.ring(rect.inflate(2.0), radius + 2.0, 2.0, c::FOCUS);
    }

    // Captions sit on the unscaled card so text never shimmers during the focus ease.
    let title = if focused {
        style(Weight::SemiBold, 0.0, Color::WHITE)
    } else {
        style(Weight::Regular, 0.0, c::MUTED)
    };
    match kind {
        RowKind::Landscape => {
            let y = base.y + 203.0;
            let title_w = if item.sub.is_empty() { base.w } else { 230.0 };
            let st = TextStyle {
                size: 20.0,
                ..title
            };
            r.label(
                Rect::new(base.x, y, title_w, 28.0),
                &item.title,
                &st,
                Align::Left,
            );
            if !item.sub.is_empty() {
                let sub = style(Weight::Regular, 20.0, c::DIM);
                r.label(
                    Rect::new(base.x + 230.0, y, 110.0, 28.0),
                    &item.sub,
                    &sub,
                    Align::Right,
                );
            }
        }
        RowKind::Poster => {
            let st = TextStyle {
                size: 18.0,
                ..title
            };
            r.label(
                Rect::new(base.x, base.y + 297.0, base.w, 26.0),
                &item.title,
                &st,
                Align::Left,
            );
        }
    }
}
