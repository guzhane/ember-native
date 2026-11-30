//! Live TV (SPEC §5.4): the page (favourites row + category grid) and the channel grid of
//! one category (`LiveGroup`). Geometry is skin.ember's (`Custom_1152_EmberLive.xml`,
//! `EmberChannelTile`, `EmberChannelRow`, `EmberCategoryCard`), which refines the mockup's
//! `#live` frame by a few pixels.

use std::time::Instant;

use ember_core::color::tokens as c;
use ember_core::{Color, Key, Rect, Tween};
use ember_render::{Align, Fit, ImageReq, Renderer, Weight, CANVAS_H, CANVAS_W};

use crate::widgets::{focus_amount, focus_ring, style, Page, FOCUS_MS, FOCUS_SCALE, MARGIN};
use crate::{ItemRef, Kind, Outcome, PlayRequest, Route, Screen, Source};

// ---- view models -----------------------------------------------------------------------

/// One channel tile (close to `ember_data::model::Channel`).
#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    /// Xtream stream id; becomes `ItemRef::id` of the play request.
    pub id: String,
    pub num: i64,
    pub name: String,
    /// Local transparent dark-theme picon (or provider logo). Empty: the name is drawn in
    /// the tile instead.
    pub picon: String,
    /// Shows the red live dot (`e_live`) in the tile's top-right corner.
    pub live: bool,
    /// Programme on now (EPG); empty without a guide.
    pub now: String,
}

/// One category card (close to `ember_data::model::LiveGroup`).
#[derive(Clone, Debug, PartialEq)]
pub struct Category {
    pub id: String,
    pub name: String,
    pub count: u32,
    /// Up to two channel logos for the card's top-right corner.
    pub logos: Vec<String>,
}

/// Everything the Live TV page shows.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct LiveModel {
    /// Configured favourites (16 on the reference box), in display order.
    pub favourites: Vec<Channel>,
    pub categories: Vec<Category>,
}

/// One category's channels.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct GroupModel {
    pub name: String,
    pub channels: Vec<Channel>,
}

// ---- geometry --------------------------------------------------------------------------

const TILE_W: f32 = 256.0;
const TILE_H: f32 = 144.0;
const TILE_PITCH: f32 = 284.0;
/// Tile + caption + guide bar slot; the channel grid's row pitch.
const TILE_ROW_PITCH: f32 = 230.0;
const FAV_TITLE_Y: f32 = 166.0;
const FAV_Y: f32 = 224.0;
const CAT_TITLE_Y: f32 = 470.0;
const CAT_W: f32 = 411.0;
const CAT_H: f32 = 196.0;
const CAT_PITCH_X: f32 = 439.0;
const CAT_PITCH_Y: f32 = 224.0;
const CAT_Y: f32 = 526.0;
const CAT_COLS: usize = 4;
/// Top of the category panel (cards scroll under this edge).
const CAT_CLIP_Y: f32 = 502.0;
const GRID_COLS: usize = 6;
const GRID_Y: f32 = 224.0;
const GRID_CLIP_Y: f32 = 200.0;
/// Rows of the channel grid that fit whole below the title.
const GRID_ROWS_VISIBLE: usize = 3;
const SCROLL_MS: u64 = 240;

/// Category card tones (skin `tools/make_media.py` TONES; 135° gradient to `CARD_END`).
/// Design data like the art, not UI tokens.
const TONES: [u32; 12] = [
    0xFF3A1F22, 0xFF1F2A3A, 0xFF1F3326, 0xFF33261A, 0xFF2A2E1C, 0xFF3A2A12, 0xFF2C1F3A, 0xFF14303A,
    0xFF3A1F33, 0xFF1F3A36, 0xFF33331A, 0xFF262A33,
];
const CARD_END: u32 = 0xFF151517;

fn row_title(r: &mut Renderer, y: f32, text: &str) -> f32 {
    let st = style(Weight::SemiBold, 28.0, c::TEXT);
    r.label(Rect::new(MARGIN, y, 1200.0, 36.0), text, &st, Align::Left)
}

fn play(ch: &Channel) -> Outcome {
    Outcome::Play(PlayRequest {
        item: ItemRef {
            source: Source::Live,
            kind: Kind::Channel,
            id: ch.id.clone(),
        },
        resume: None,
    })
}

/// A 256x144 channel tile with the channel name below (`EmberChannelTile`).
fn channel_tile(r: &mut Renderer, base: Rect, ch: &Channel, amount: f32, focused: bool) {
    let focused = focused && !crate::widgets::focus_hidden();
    let s = 1.0 + FOCUS_SCALE * amount;
    let rect = base.scaled(s);
    let radius = 12.0 * s;
    r.fill(rect, radius, c::TILE);
    let (cx, cy) = rect.center();
    let logo_box = Rect::new(cx - 80.0, cy - 38.0, 160.0, 76.0);
    let mut fallback = ch.picon.is_empty();
    if !fallback {
        let req = ImageReq::file(&ch.picon, 160, 76, Fit::Contain);
        if r.image_in(&req, logo_box, 0.5, 0.5, Color::WHITE).is_none() && r.image_failed(&req) {
            fallback = true;
        }
    }
    if fallback {
        let st = style(Weight::SemiBold, 22.0, c::TEXT2);
        r.label(
            Rect::new(rect.x + 20.0, cy - 18.0, rect.w - 40.0, 36.0),
            &ch.name,
            &st,
            Align::Center,
        );
    }
    let num = style(Weight::SemiBold, 16.0, c::DIM);
    r.label(
        Rect::new(rect.x + 14.0 * s, rect.y + 8.0 * s, 80.0, 28.0),
        &ch.num.to_string(),
        &num,
        Align::Left,
    );
    if ch.live {
        let dot = Rect::new(rect.x + 232.0 * s, rect.y + 14.0 * s, 10.0, 10.0);
        r.fill(dot, 5.0, c::LIVE);
    }
    if focused {
        focus_ring(r, rect, radius);
    }
    // Caption: the programme on now where there is a guide; otherwise the channel name, but
    // only under a picon (a picon-less tile already has its name inside).
    let caption = if !ch.now.is_empty() {
        ch.now.as_str()
    } else if fallback {
        return;
    } else {
        ch.name.as_str()
    };
    let st = if focused {
        style(Weight::SemiBold, 18.0, Color::WHITE)
    } else {
        style(Weight::Regular, 18.0, c::TEXT2)
    };
    r.label(
        Rect::new(base.x, base.y + 154.0, base.w, 26.0),
        caption,
        &st,
        Align::Left,
    );
}

fn lerp(a: Color, b: Color, t: f32) -> Color {
    let ch = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u32;
    Color::argb(
        (ch(a.a(), b.a()) << 24)
            | (ch(a.r(), b.r()) << 16)
            | (ch(a.g(), b.g()) << 8)
            | ch(a.b(), b.b()),
    )
}

/// The skin's 135° `tone -> CARD_END` card background inside a rounded rect: horizontal
/// gradient bands (exact along x, 8 px steps along y, under one colour step), the bands in
/// the corner zones inset by the radius, and the four corners as solid clipped squares.
fn tone_card(r: &mut Renderer, rect: Rect, radius: f32, tone: Color) {
    let end = Color::argb(CARD_END);
    let at = |fx: f32, fy: f32| lerp(tone, end, ((fx + fy) * 0.5).clamp(0.0, 1.0));
    let mut y = rect.y;
    while y < rect.bottom() - 0.01 {
        let in_corner = y < rect.y + radius || y >= rect.bottom() - radius;
        let mut h = if in_corner { radius / 2.0 } else { 8.0 };
        if !in_corner && y + h > rect.bottom() - radius {
            h = rect.bottom() - radius - y;
        }
        h = h.min(rect.bottom() - y);
        let fy = (y + h * 0.5 - rect.y) / rect.h;
        let (x0, x1) = if in_corner {
            (rect.x + radius, rect.right() - radius)
        } else {
            (rect.x, rect.right())
        };
        let fx0 = (x0 - rect.x) / rect.w;
        let fx1 = (x1 - rect.x) / rect.w;
        r.gradient_h(
            Rect::new(x0, y, x1 - x0, h),
            &[(0.0, at(fx0, fy)), (1.0, at(fx1, fy))],
        );
        y += h;
    }
    let k = radius / rect.w;
    let m = radius / rect.h;
    for (x, y, fx, fy) in [
        (rect.x, rect.y, k * 0.5, m * 0.5),
        (rect.right() - radius, rect.y, 1.0 - k * 0.5, m * 0.5),
        (rect.x, rect.bottom() - radius, k * 0.5, 1.0 - m * 0.5),
        (
            rect.right() - radius,
            rect.bottom() - radius,
            1.0 - k * 0.5,
            1.0 - m * 0.5,
        ),
    ] {
        r.fill_clipped(Rect::new(x, y, radius, radius), rect, radius, at(fx, fy));
    }
}

/// A 411x196 category card (`EmberCategoryCard`).
fn category_card(
    r: &mut Renderer,
    base: Rect,
    cat: &Category,
    tone: Color,
    amount: f32,
    focused: bool,
) {
    let s = 1.0 + FOCUS_SCALE * amount;
    let rect = base.scaled(s);
    let radius = 14.0 * s;
    tone_card(r, rect, radius, tone);
    // Up to two logos, right-aligned in 80x46 slots from the top-right corner.
    for (i, logo) in cat.logos.iter().filter(|l| !l.is_empty()).take(2).enumerate() {
        let slot = Rect::new(
            rect.right() - (20.0 + 80.0) * s - i as f32 * 84.0 * s,
            rect.y + 22.0 * s,
            80.0,
            46.0,
        );
        r.image_in(
            &ImageReq::file(logo, 80, 46, Fit::Contain),
            slot,
            1.0,
            0.5,
            Color::WHITE,
        );
    }
    let name = style(Weight::Bold, 30.0, Color::WHITE);
    r.label(
        Rect::new(rect.x + 26.0 * s, rect.y + 104.0 * s, 360.0, 40.0),
        &cat.name,
        &name,
        Align::Left,
    );
    let count = style(Weight::Regular, 18.0, Color::WHITE.fade(0.7));
    let label = format!("{} channels", cat.count);
    r.label(
        Rect::new(rect.x + 26.0 * s, rect.y + 144.0 * s, 360.0, 28.0),
        &label,
        &count,
        Align::Left,
    );
    if focused {
        focus_ring(r, rect, radius);
    }
}

/// Whole-card scrolling as on Home: the target only moves when `[lo, lo+len)` would leave
/// the `view`, and then by whole pitches.
fn scroll_to(current: f32, index: usize, pitch: f32, len: f32, view: f32) -> f32 {
    let lo = index as f32 * pitch;
    let hi = lo + len;
    if lo < current {
        lo
    } else if hi > current + view {
        ((hi - view) / pitch).ceil() * pitch
    } else {
        current
    }
}

/// Grid navigation shared by the category grid and the channel grid. Returns the new
/// index, or `None` at an edge.
fn grid_move(i: usize, len: usize, cols: usize, key: Key) -> Option<usize> {
    let (row, col) = (i / cols, i % cols);
    let rows = len.div_ceil(cols);
    match key {
        Key::Left if col > 0 => Some(i - 1),
        Key::Right if col + 1 < cols && i + 1 < len => Some(i + 1),
        Key::Up if row > 0 => Some(i - cols),
        // Down into a shorter last row lands on its last item (Kodi panel behaviour).
        Key::Down if row + 1 < rows => Some((i + cols).min(len - 1)),
        _ => None,
    }
}

// ---- Live TV page ----------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LiveFocus {
    Fav(usize),
    Cat(usize),
}

pub struct LiveTv {
    model: LiveModel,
    focus: LiveFocus,
    prev: LiveFocus,
    anim: Tween,
    /// Remembered positions so Up/Down return where focus left each section.
    last_fav: usize,
    last_cat: usize,
    fav_scroll: Tween,
    cat_scroll: Tween,
}

impl LiveTv {
    pub fn new(model: LiveModel, now: Instant) -> Self {
        let focus = if model.favourites.is_empty() {
            LiveFocus::Cat(0)
        } else {
            LiveFocus::Fav(0)
        };
        LiveTv {
            model,
            focus,
            prev: focus,
            anim: Tween::fixed(1.0, now),
            last_fav: 0,
            last_cat: 0,
            fav_scroll: Tween::fixed(0.0, now),
            cat_scroll: Tween::fixed(0.0, now),
        }
    }

    /// Replace the data (sync finished); focus is clamped and kept where possible.
    pub fn set_model(&mut self, model: LiveModel, now: Instant) {
        self.model = model;
        let favs = self.model.favourites.len();
        let cats = self.model.categories.len();
        self.last_fav = self.last_fav.min(favs.saturating_sub(1));
        self.last_cat = self.last_cat.min(cats.saturating_sub(1));
        self.focus = match self.focus {
            LiveFocus::Fav(_) if favs == 0 => LiveFocus::Cat(self.last_cat),
            LiveFocus::Fav(i) => LiveFocus::Fav(i.min(favs - 1)),
            LiveFocus::Cat(_) if cats == 0 && favs > 0 => LiveFocus::Fav(self.last_fav),
            LiveFocus::Cat(i) => LiveFocus::Cat(i.min(cats.saturating_sub(1))),
        };
        self.prev = self.focus;
        self.rescroll(now);
    }

    pub fn focus(&self) -> LiveFocus {
        self.focus
    }

    fn move_to(&mut self, f: LiveFocus, now: Instant) -> Outcome {
        self.prev = self.focus;
        self.focus = f;
        match f {
            LiveFocus::Fav(i) => self.last_fav = i,
            LiveFocus::Cat(i) => self.last_cat = i,
        }
        self.anim.restart(0.0, 1.0, now, FOCUS_MS);
        self.rescroll(now);
        Outcome::Changed
    }

    fn rescroll(&mut self, now: Instant) {
        let view = CANVAS_W - 2.0 * MARGIN;
        let fav = match self.focus {
            LiveFocus::Fav(i) => scroll_to(self.fav_scroll.target(), i, TILE_PITCH, TILE_W, view),
            LiveFocus::Cat(_) => scroll_to(
                self.fav_scroll.target(),
                self.last_fav,
                TILE_PITCH,
                TILE_W,
                view,
            ),
        };
        self.fav_scroll.go(fav, now, SCROLL_MS);
        // Two whole category rows fit; the third peeks in under the bottom edge.
        let cat = match self.focus {
            LiveFocus::Cat(i) => scroll_to(
                self.cat_scroll.target(),
                i / CAT_COLS,
                CAT_PITCH_Y,
                CAT_H,
                CAT_PITCH_Y + CAT_H,
            ),
            LiveFocus::Fav(_) => self.cat_scroll.target(),
        };
        self.cat_scroll.go(cat, now, SCROLL_MS);
    }
}

impl Screen for LiveTv {
    fn key(&mut self, key: Key, now: Instant) -> Outcome {
        let favs = self.model.favourites.len();
        let cats = self.model.categories.len();
        match (self.focus, key) {
            (_, Key::Back) => Outcome::Ignored,
            (LiveFocus::Fav(i), Key::Ok) => match self.model.favourites.get(i) {
                Some(ch) => play(ch),
                None => Outcome::Consumed,
            },
            (LiveFocus::Cat(i), Key::Ok) => match self.model.categories.get(i) {
                Some(cat) => Outcome::Open(Route::LiveGroup(cat.name.clone())),
                None => Outcome::Consumed,
            },
            (LiveFocus::Fav(_), Key::Up) => Outcome::Ignored,
            (LiveFocus::Fav(i), Key::Left) if i > 0 => self.move_to(LiveFocus::Fav(i - 1), now),
            (LiveFocus::Fav(i), Key::Right) if i + 1 < favs => {
                self.move_to(LiveFocus::Fav(i + 1), now)
            }
            (LiveFocus::Fav(_), Key::Down) if cats > 0 => {
                self.move_to(LiveFocus::Cat(self.last_cat), now)
            }
            (LiveFocus::Cat(i), Key::Up) if i < CAT_COLS => {
                if favs > 0 {
                    self.move_to(LiveFocus::Fav(self.last_fav), now)
                } else {
                    Outcome::Ignored
                }
            }
            (LiveFocus::Cat(i), Key::Up | Key::Down | Key::Left | Key::Right) => {
                match grid_move(i, cats, CAT_COLS, key) {
                    Some(n) => self.move_to(LiveFocus::Cat(n), now),
                    None => Outcome::Consumed,
                }
            }
            (LiveFocus::Fav(_), Key::Down | Key::Left | Key::Right) => Outcome::Consumed,
            _ => Outcome::Ignored,
        }
    }

    fn animating(&self, now: Instant) -> bool {
        self.anim.active(now) || self.fav_scroll.active(now) || self.cat_scroll.active(now)
    }

    fn draw(&self, r: &mut Renderer, now: Instant) {
        row_title(r, FAV_TITLE_Y, "Favourites");
        if self.model.favourites.is_empty() {
            let st = style(Weight::Regular, 22.0, c::DIM);
            r.label(
                Rect::new(MARGIN, FAV_Y, 1200.0, TILE_H),
                "No favourite channels",
                &st,
                Align::Left,
            );
        }
        let dx = self.fav_scroll.get(now);
        r.set_clip(Some(Rect::new(72.0, FAV_Y - 24.0, CANVAS_W - 72.0, 230.0)));
        for (i, ch) in self.model.favourites.iter().enumerate() {
            let base = Rect::new(MARGIN + i as f32 * TILE_PITCH - dx, FAV_Y, TILE_W, TILE_H);
            if base.right() < 0.0 || base.x > CANVAS_W {
                continue;
            }
            let me = LiveFocus::Fav(i);
            let amount = focus_amount(&self.focus, &self.prev, &me, &self.anim, now);
            channel_tile(r, base, ch, amount, self.focus == me);
        }
        r.set_clip(None);
        // Right-edge scrim while more favourites wait off screen (`scrim_r`).
        let last = MARGIN + self.model.favourites.len() as f32 * TILE_PITCH - dx;
        if last > CANVAS_W {
            let scrim = Rect::new(CANVAS_W - 128.0, FAV_Y - 24.0, 128.0, 230.0);
            r.gradient_h(scrim, &[(0.0, c::BASE.fade(0.0)), (1.0, c::BASE)]);
        }

        row_title(r, CAT_TITLE_Y, "Categories");
        let dy = self.cat_scroll.get(now);
        r.set_clip(Some(Rect::new(
            0.0,
            CAT_CLIP_Y,
            CANVAS_W,
            CANVAS_H - CAT_CLIP_Y,
        )));
        for (i, cat) in self.model.categories.iter().enumerate() {
            let (row, col) = (i / CAT_COLS, i % CAT_COLS);
            let base = Rect::new(
                MARGIN + col as f32 * CAT_PITCH_X,
                CAT_Y + row as f32 * CAT_PITCH_Y - dy,
                CAT_W,
                CAT_H,
            );
            if base.bottom() < CAT_CLIP_Y || base.y > CANVAS_H {
                continue;
            }
            let me = LiveFocus::Cat(i);
            let amount = focus_amount(&self.focus, &self.prev, &me, &self.anim, now);
            let tone = Color::argb(TONES[i % TONES.len()]);
            category_card(r, base, cat, tone, amount, self.focus == me);
        }
        r.set_clip(None);
    }

    fn page(&self) -> Option<Page> {
        Some(Page::Live)
    }
}

// ---- channel grid of one category --------------------------------------------------------

pub struct LiveGroup {
    model: GroupModel,
    focus: usize,
    prev: usize,
    anim: Tween,
    scroll: Tween,
}

impl LiveGroup {
    pub fn new(model: GroupModel, now: Instant) -> Self {
        LiveGroup {
            model,
            focus: 0,
            prev: 0,
            anim: Tween::fixed(1.0, now),
            scroll: Tween::fixed(0.0, now),
        }
    }

    pub fn set_model(&mut self, model: GroupModel, now: Instant) {
        self.model = model;
        self.focus = self.focus.min(self.model.channels.len().saturating_sub(1));
        self.prev = self.focus;
        self.rescroll(now);
    }

    pub fn focus(&self) -> usize {
        self.focus
    }

    fn rescroll(&mut self, now: Instant) {
        let row = self.focus / GRID_COLS;
        let view = GRID_ROWS_VISIBLE as f32 * TILE_ROW_PITCH;
        let t = scroll_to(
            self.scroll.target(),
            row,
            TILE_ROW_PITCH,
            TILE_ROW_PITCH,
            view,
        );
        self.scroll.go(t, now, SCROLL_MS);
    }
}

impl Screen for LiveGroup {
    fn key(&mut self, key: Key, now: Instant) -> Outcome {
        let len = self.model.channels.len();
        match key {
            Key::Back => Outcome::Back,
            Key::Ok => match self.model.channels.get(self.focus) {
                Some(ch) => play(ch),
                None => Outcome::Consumed,
            },
            Key::Up if self.focus < GRID_COLS => Outcome::Ignored,
            Key::Up | Key::Down | Key::Left | Key::Right => {
                match grid_move(self.focus, len, GRID_COLS, key) {
                    Some(n) => {
                        self.prev = self.focus;
                        self.focus = n;
                        self.anim.restart(0.0, 1.0, now, FOCUS_MS);
                        self.rescroll(now);
                        Outcome::Changed
                    }
                    None => Outcome::Consumed,
                }
            }
            _ => Outcome::Ignored,
        }
    }

    fn animating(&self, now: Instant) -> bool {
        self.anim.active(now) || self.scroll.active(now)
    }

    fn draw(&self, r: &mut Renderer, now: Instant) {
        let w = row_title(r, FAV_TITLE_Y, &self.model.name);
        let count = format!("{} channels", self.model.channels.len());
        let st = style(Weight::Regular, 22.0, c::DIM);
        r.label(
            Rect::new(MARGIN + w + 18.0, FAV_TITLE_Y, 400.0, 36.0),
            &count,
            &st,
            Align::Left,
        );
        if self.model.channels.is_empty() {
            r.label(
                Rect::new(MARGIN, GRID_Y, 1200.0, TILE_H),
                "No channels in this category",
                &st,
                Align::Left,
            );
        }
        let dy = self.scroll.get(now);
        r.set_clip(Some(Rect::new(
            0.0,
            GRID_CLIP_Y,
            CANVAS_W,
            CANVAS_H - GRID_CLIP_Y,
        )));
        for (i, ch) in self.model.channels.iter().enumerate() {
            let (row, col) = (i / GRID_COLS, i % GRID_COLS);
            let base = Rect::new(
                MARGIN + col as f32 * TILE_PITCH,
                GRID_Y + row as f32 * TILE_ROW_PITCH - dy,
                TILE_W,
                TILE_H,
            );
            if base.bottom() + 40.0 < GRID_CLIP_Y || base.y > CANVAS_H {
                continue;
            }
            let amount = focus_amount(&self.focus, &self.prev, &i, &self.anim, now);
            channel_tile(r, base, ch, amount, self.focus == i);
        }
        r.set_clip(None);
    }

    fn page(&self) -> Option<Page> {
        Some(Page::Live)
    }
}

// ---- samples -----------------------------------------------------------------------------

const SAMPLE_FAVS: [(&str, &str); 16] = [
    ("fav0", "TRT 1"),
    ("fav1", "ATV"),
    ("fav2", "Show TV"),
    ("fav3", "Kanal D"),
    ("fav4", "Star TV"),
    ("g0_0", "TRT 4K"),
    ("g2_0", "A Spor"),
    ("g2_2", "TRT Spor"),
    ("", "S Sport"),
    ("g1_0", "TGRT Haber"),
    ("g1_2", "Medya Haber"),
    ("g3_0", "Sinema TV"),
    ("", "Tivibu Spor"),
    ("g7_0", "beIN Sports Haber"),
    ("g4_0", "TRT Belgesel"),
    ("g6_0", "Power Türk"),
];

fn sample_channel(art: &str, i: usize, img: &str, name: &str) -> Channel {
    Channel {
        id: format!("{}", 1000 + i),
        num: i as i64 + 1,
        name: name.to_string(),
        picon: if img.is_empty() {
            String::new()
        } else {
            format!("{art}/{img}.png")
        },
        live: true,
        now: String::new(),
    }
}

pub fn sample_model(art: &str) -> LiveModel {
    let favourites = SAMPLE_FAVS
        .iter()
        .enumerate()
        .map(|(i, (img, n))| sample_channel(art, i, img, n))
        .collect();
    let cats: [(&str, u32, &[&str]); 8] = [
        ("Türkiye", 39, &["g0_0", "g0_1"]),
        ("Haber", 47, &["g1_0", "g1_2"]),
        ("Spor", 63, &["g2_0", "g2_2"]),
        ("Sinema", 66, &["g3_0", "g3_2"]),
        ("Belgesel", 29, &["g4_0", "g4_2"]),
        ("Çocuk & Dini", 22, &["g5_0", "g5_1"]),
        ("Müzik", 21, &["g6_0"]),
        ("Maç", 24, &["g7_0"]),
    ];
    let categories = cats
        .iter()
        .enumerate()
        .map(|(i, (n, count, logos))| Category {
            id: format!("{}", i + 1),
            name: n.to_string(),
            count: *count,
            // The card lists logos right to left, like the skin's logo1/logo2 slots.
            logos: logos
                .iter()
                .rev()
                .map(|l| format!("{art}/{l}.png"))
                .collect(),
        })
        .collect();
    LiveModel {
        favourites,
        categories,
    }
}

pub fn sample_group_model(art: &str) -> GroupModel {
    let names = [
        ("g2_0", "A Spor"),
        ("g2_2", "TRT Spor"),
        ("", "beIN Sports 3"),
        ("", "beIN Sports 4"),
        ("", "beIN Sports Max 1"),
        ("", "beIN Sports Max 2"),
        ("g7_0", "beIN Sports Haber"),
        ("", "TRT Spor Yıldız"),
        ("", "S Sport"),
        ("", "S Sport 2"),
        ("", "Tivibu Spor"),
        ("", "Tivibu Spor 2"),
        ("", "Smart Spor"),
        ("", "Spor Smart 2"),
        ("", "Eurosport 1"),
        ("", "Eurosport 2"),
        ("", "Sports TV"),
        ("", "TJK TV"),
        ("", "Fight Box"),
        ("", "Fast & Fun Box"),
    ];
    GroupModel {
        name: "Spor".to_string(),
        channels: names
            .iter()
            .enumerate()
            .map(|(i, (img, n))| sample_channel(art, i, img, n))
            .collect(),
    }
}

pub fn sample(art_dir: &str) -> Box<dyn Screen> {
    Box::new(LiveTv::new(sample_model(art_dir), Instant::now()))
}

pub fn sample_group(art_dir: &str) -> Box<dyn Screen> {
    Box::new(LiveGroup::new(sample_group_model(art_dir), Instant::now()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(s: &mut dyn Screen, now: Instant, keys: &[Key]) -> Outcome {
        let mut last = Outcome::Ignored;
        for k in keys {
            last = s.key(*k, now);
        }
        last
    }

    #[test]
    fn favourites_then_categories() {
        let now = Instant::now();
        let mut s = LiveTv::new(sample_model("/art"), now);
        assert_eq!(s.focus(), LiveFocus::Fav(0));
        assert_eq!(s.key(Key::Left, now), Outcome::Consumed);
        assert_eq!(
            s.key(Key::Up, now),
            Outcome::Ignored,
            "Up goes to the top menu"
        );
        press(&mut s, now, &[Key::Right; 20]);
        assert_eq!(s.focus(), LiveFocus::Fav(15));
        assert!(s.fav_scroll.target() > 0.0);
        assert_eq!(s.fav_scroll.target() % TILE_PITCH, 0.0);
        match s.key(Key::Ok, now) {
            Outcome::Play(p) => {
                assert_eq!(p.item.source, Source::Live);
                assert_eq!(p.item.kind, Kind::Channel);
                assert_eq!(p.item.id, "1015");
                assert_eq!(p.resume, None);
            }
            o => panic!("{o:?}"),
        }
        press(&mut s, now, &[Key::Down, Key::Right, Key::Down, Key::Right]);
        assert_eq!(s.focus(), LiveFocus::Cat(6));
        assert_eq!(s.key(Key::Down, now), Outcome::Consumed);
        assert_eq!(
            s.key(Key::Ok, now),
            Outcome::Open(Route::LiveGroup("Müzik".into()))
        );
        press(&mut s, now, &[Key::Up, Key::Up]);
        assert_eq!(
            s.focus(),
            LiveFocus::Fav(15),
            "Up returns to the remembered favourite"
        );
        assert_eq!(s.key(Key::Down, now), Outcome::Changed);
        assert_eq!(
            s.focus(),
            LiveFocus::Cat(2),
            "Down returns to the remembered category"
        );
        assert_eq!(
            s.key(Key::Back, now),
            Outcome::Ignored,
            "the shell leaves the page"
        );
    }

    #[test]
    fn no_favourites_starts_in_categories() {
        let now = Instant::now();
        let mut m = sample_model("/art");
        m.favourites.clear();
        let mut s = LiveTv::new(m, now);
        assert_eq!(s.focus(), LiveFocus::Cat(0));
        assert_eq!(s.key(Key::Up, now), Outcome::Ignored);
    }

    #[test]
    fn shorter_last_row() {
        assert_eq!(grid_move(2, 6, 4, Key::Down), Some(5));
        assert_eq!(grid_move(5, 6, 4, Key::Right), None);
        assert_eq!(grid_move(5, 6, 4, Key::Up), Some(1));
        assert_eq!(grid_move(3, 4, 4, Key::Right), None);
    }

    #[test]
    fn category_grid_scrolls_by_rows() {
        let now = Instant::now();
        let mut m = sample_model("/art");
        let extra = m.categories.clone();
        m.categories.extend(extra);
        let mut s = LiveTv::new(m, now);
        press(&mut s, now, &[Key::Down, Key::Down]);
        assert_eq!(s.cat_scroll.target(), 0.0, "two rows fit");
        s.key(Key::Down, now);
        assert_eq!(s.cat_scroll.target(), CAT_PITCH_Y);
        press(&mut s, now, &[Key::Up, Key::Up]);
        assert_eq!(s.cat_scroll.target(), 0.0);
    }

    #[test]
    fn group_grid() {
        let now = Instant::now();
        let mut s = LiveGroup::new(sample_group_model("/art"), now);
        assert_eq!(s.key(Key::Up, now), Outcome::Ignored);
        press(&mut s, now, &[Key::Down, Key::Down, Key::Down]);
        assert_eq!(s.focus(), 18);
        assert_eq!(
            s.scroll.target(),
            TILE_ROW_PITCH,
            "the fourth row scrolls one row up"
        );
        assert_eq!(s.key(Key::Right, now), Outcome::Changed);
        assert_eq!(
            s.key(Key::Right, now),
            Outcome::Consumed,
            "short last row ends at 19"
        );
        assert!(matches!(s.key(Key::Ok, now), Outcome::Play(_)));
        assert_eq!(s.key(Key::Back, now), Outcome::Back);
        assert!(!s.animating(now + std::time::Duration::from_secs(1)));
    }
}
