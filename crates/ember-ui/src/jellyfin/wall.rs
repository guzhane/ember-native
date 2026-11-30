//! Pieces shared by the Jellyfin and Trex pages: the poster view model, a virtualized
//! 8-column poster wall (focus, whole-row scrolling, drawing only the visible rows), a
//! horizontal poster row, and the page header controls (Movies | Shows segmented tabs,
//! capsule buttons). Geometry follows skin.ember `EmberWall`, `EmberPosterRow`,
//! `EmberTabHeader` and `EmberCapsuleButton` (Includes_Ember.xml).
//!
//! Candidates for promotion to `widgets`: [`segmented_tabs`], [`capsule`], [`poster`]
//! (poster card + NEW / #rank tag), [`Grid`] + [`draw_grid`].

use std::ops::Range;
use std::time::Instant;

use ember_core::color::tokens as c;
use ember_core::{Color, Key, Rect, Tween};
use ember_render::{Align, Fit, ImageReq, Renderer, Weight, CANVAS_H, CANVAS_W};

use crate::widgets::{self, style, MARGIN, POSTER_H, POSTER_W};
use crate::ItemRef;

/// Columns of a full-width wall (skin panel 1776 wide, 219 px items).
pub const COLS: usize = 8;
/// Card pitch: 191 + 28 gap across, 287 + caption + gap down (skin itemlayout 219x359).
pub const PITCH_X: f32 = 219.0;
pub const PITCH_Y: f32 = 359.0;
/// Poster plus caption: 287 + 10 + 26.
const CARD_SPAN: f32 = POSTER_H + 36.0;
/// Whole (focusable) rows on screen at rest. Below them the top of the next row peeks out,
/// fading into the page background, so the wall reads as scrollable; it is never focused.
pub const VISIBLE_ROWS: usize = 2;
/// Rows drawn beyond the visible ones: the peek row.
pub const PEEK_ROWS: usize = 1;
/// Room left around the cards for the 1.03 scale and the focus ring.
pub const CLIP_PAD: f32 = 24.0;
/// Skin `scrolltime` for walls and rows.
pub const SCROLL_MS: u64 = 240;

/// Corner tag drawn on a poster (skin `EmberNewTag` / `EmberRankTag`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tag {
    #[default]
    None,
    /// Unwatched and among the most recently added.
    New,
    /// Position in a ranked row (Trending): `#1`, `#2`...
    Rank(u32),
}

/// One poster on a wall or row.
#[derive(Clone, PartialEq, Debug)]
pub struct Poster {
    pub item: ItemRef,
    pub title: String,
    /// Poster image path or URL (2:3).
    pub image: String,
    pub watched: bool,
    pub tag: Tag,
}

fn poster_req(image: &str) -> ImageReq {
    // Must match `widgets::poster_card` so a prefetch warms the same cache entry.
    ImageReq::file(
        image,
        POSTER_W as u32,
        POSTER_H as u32,
        Fit::Cover { fx: 50, fy: 50 },
    )
}

/// A poster card with its corner tag. `p = None` is a slot whose data has not arrived.
pub fn poster(r: &mut Renderer, base: Rect, p: Option<&Poster>, amount: f32, focused: bool) {
    let Some(p) = p else {
        let rect = base.scaled(1.0 + widgets::FOCUS_SCALE * amount);
        r.fill(rect, 10.0, c::CARD);
        if focused {
            widgets::focus_ring(r, rect, 10.0);
        }
        return;
    };
    widgets::poster_card(r, base, &p.image, &p.title, p.watched, amount, focused);
    let s = 1.0 + widgets::FOCUS_SCALE * amount;
    let rect = base.scaled(s);
    let (text, st, bg) = match p.tag {
        Tag::None => return,
        Tag::New => (
            "NEW".to_string(),
            style(Weight::Bold, 13.0, Color::WHITE).tracking(1.5),
            c::TAG,
        ),
        Tag::Rank(n) => (
            format!("#{n}"),
            style(Weight::Bold, 15.0, Color::WHITE),
            c::RANK,
        ),
    };
    let pad = if p.tag == Tag::New { 8.0 } else { 9.0 };
    let w = r.measure(&text, &st).ceil() + 2.0 * pad;
    let tag = Rect::new(rect.x + 10.0 * s, rect.y + 10.0 * s, w, 28.0);
    r.fill(tag, 4.0, bg);
    r.label(tag, &text, &st, Align::Center);
}

// ---- wall ---------------------------------------------------------------------------

pub fn rows_for(len: usize) -> usize {
    len.div_ceil(COLS)
}

/// Rows that intersect the clip when the wall is scrolled by `scroll` px (the visible rows
/// and the peek row): the only rows drawn, so cost is independent of the item count.
pub fn visible_rows(scroll: f32, len: usize) -> Range<usize> {
    let rows = rows_for(len);
    // Row k spans k*PITCH_Y .. k*PITCH_Y + CARD_SPAN in wall coordinates.
    let first = (((scroll - CLIP_PAD - CARD_SPAN) / PITCH_Y).floor() + 1.0).max(0.0) as usize;
    let view = (VISIBLE_ROWS + PEEK_ROWS) as f32 * PITCH_Y;
    let last = ((scroll + view) / PITCH_Y).ceil().max(0.0) as usize;
    first.min(rows)..last.min(rows)
}

/// What a key did to a [`Grid`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GridMove {
    Moved,
    /// Up from the first row: the page moves focus to its header.
    LeaveUp,
    /// Nothing to move to (an edge).
    Stay,
}

/// Focus and scroll state of one virtualized wall. Item data lives elsewhere; the grid only
/// needs the item count, so a sparse result set navigates the same as a full one.
#[derive(Clone, Debug)]
pub struct Grid {
    pub focus: usize,
    /// First whole row on screen.
    pub top_row: usize,
    /// Scroll offset in px (`top_row * PITCH_Y` once settled).
    pub scroll: Tween,
}

impl Grid {
    pub fn new(now: Instant) -> Self {
        Grid {
            focus: 0,
            top_row: 0,
            scroll: Tween::fixed(0.0, now),
        }
    }

    pub fn reset(&mut self, now: Instant) {
        *self = Grid::new(now);
    }

    /// Clamp after the item count shrank.
    pub fn clamp(&mut self, len: usize, now: Instant) {
        if len == 0 {
            self.reset(now);
        } else if self.focus >= len {
            self.focus = len - 1;
            self.follow(now);
        }
    }

    pub fn key(&mut self, key: Key, len: usize, now: Instant) -> GridMove {
        if len == 0 {
            return if key == Key::Up {
                GridMove::LeaveUp
            } else {
                GridMove::Stay
            };
        }
        let (row, col) = (self.focus / COLS, self.focus % COLS);
        let next = match key {
            Key::Left if col > 0 => self.focus - 1,
            Key::Right if col + 1 < COLS && self.focus + 1 < len => self.focus + 1,
            Key::Up if row == 0 => return GridMove::LeaveUp,
            Key::Up => self.focus - COLS,
            // Into a short last row: its last item, as a Kodi panel does.
            Key::Down if row + 1 < rows_for(len) => (self.focus + COLS).min(len - 1),
            _ => return GridMove::Stay,
        };
        self.focus = next;
        self.follow(now);
        GridMove::Moved
    }

    /// Scroll by whole rows only when the focus leaves the visible rows.
    fn follow(&mut self, now: Instant) {
        let row = self.focus / COLS;
        if row < self.top_row {
            self.top_row = row;
        } else if row >= self.top_row + VISIBLE_ROWS {
            self.top_row = row + 1 - VISIBLE_ROWS;
        }
        self.scroll
            .go(self.top_row as f32 * PITCH_Y, now, SCROLL_MS);
    }

    /// Item indices on screen once the scroll settles, plus `extra` rows either side
    /// (what a lazily paged wall should have loaded).
    pub fn wanted(&self, len: usize, extra: usize) -> Range<usize> {
        let first = self.top_row.saturating_sub(extra) * COLS;
        let last = ((self.top_row + VISIBLE_ROWS + PEEK_ROWS + extra) * COLS).min(len);
        first.min(last)..last
    }
}

/// Draw the visible rows of a wall whose first card row starts at `top` (canvas y).
/// `get(i)` returns item `i` (or `None` if not loaded); `amount(i)` its focus progress;
/// `focused` the item that has focus, if the wall has it.
#[allow(clippy::too_many_arguments)]
pub fn draw_grid<'a>(
    r: &mut Renderer,
    top: f32,
    grid: &Grid,
    len: usize,
    get: impl Fn(usize) -> Option<&'a Poster>,
    amount: impl Fn(usize) -> f32,
    focused: Option<usize>,
    now: Instant,
) {
    let scroll = grid.scroll.get(now);
    // Down to the canvas bottom: the whole rows, then the peek row.
    let clip = Rect::new(0.0, top - CLIP_PAD, CANVAS_W, CANVAS_H - (top - CLIP_PAD));
    r.set_clip(Some(clip));
    for row in visible_rows(scroll, len) {
        let y = top + row as f32 * PITCH_Y - scroll;
        for i in row * COLS..((row + 1) * COLS).min(len) {
            let x = MARGIN + (i % COLS) as f32 * PITCH_X;
            let base = Rect::new(x, y, POSTER_W, POSTER_H);
            poster(r, base, get(i), amount(i), focused == Some(i));
        }
    }
    r.set_clip(None);
    // The peek row fades into the page background. It fades out as the last row scrolls
    // up into the visible ones (no fade under the last row).
    let rows = rows_for(len);
    let below = (rows as f32 * PITCH_Y - scroll) / PITCH_Y - VISIBLE_ROWS as f32;
    let peek = below.clamp(0.0, 1.0);
    let fade_top = top - CLIP_PAD + VISIBLE_ROWS as f32 * PITCH_Y;
    if peek > 0.0 && fade_top < CANVAS_H {
        let base = |a: f32| c::BASE.fade(a);
        r.gradient_v(
            Rect::new(0.0, fade_top, CANVAS_W, CANVAS_H - fade_top),
            &[
                (0.0, base(0.35 * peek)),
                (0.75, base(peek)),
                (1.0, base(peek)),
            ],
        );
    }
    // Warm the rows next in the direction of travel so they are decoded before they slide in.
    let target_top = grid.top_row;
    for row in [
        target_top.wrapping_sub(1),
        target_top + VISIBLE_ROWS,
        target_top + VISIBLE_ROWS + PEEK_ROWS,
    ] {
        if row < rows {
            for i in row * COLS..((row + 1) * COLS).min(len) {
                if let Some(p) = get(i) {
                    if !p.image.is_empty() {
                        r.prefetch(&poster_req(&p.image));
                    }
                }
            }
        }
    }
}

/// Outcome for a key a page has no use for: arrows at an edge are swallowed (no focus
/// escape sideways), anything else (Home, Menu, PlayPause...) goes to the shell.
pub fn unhandled(key: Key) -> crate::Outcome {
    match key {
        Key::Left | Key::Right | Key::Up | Key::Down => crate::Outcome::Consumed,
        _ => crate::Outcome::Ignored,
    }
}

// ---- horizontal row -------------------------------------------------------------------

/// Horizontal scroll target that keeps card `col` on screen, moving by whole cards
/// (as Home's rows do). `current` is the present target.
pub fn row_scroll_target(current: f32, col: usize) -> f32 {
    let view = CANVAS_W - 2.0 * MARGIN;
    let (left, right) = (col as f32 * PITCH_X, col as f32 * PITCH_X + POSTER_W);
    if left < current {
        left
    } else if right > current + view {
        ((right - view) / PITCH_X).ceil() * PITCH_X
    } else {
        current
    }
}

/// A horizontal poster row (skin `EmberPosterRow`: runs to the right screen edge, with a
/// base-coloured fade over the peeking card while more follow).
pub fn draw_row(
    r: &mut Renderer,
    top: f32,
    items: &[Poster],
    scroll: f32,
    amount: impl Fn(usize) -> f32,
    focused: Option<usize>,
) {
    let clip = Rect::new(MARGIN - CLIP_PAD, top - CLIP_PAD, CANVAS_W, PITCH_Y);
    r.set_clip(Some(clip));
    let first = (scroll / PITCH_X).floor().max(0.0) as usize;
    let mut more = false;
    for (i, p) in items.iter().enumerate().skip(first) {
        let x = MARGIN + i as f32 * PITCH_X - scroll;
        if x >= CANVAS_W {
            more = true;
            break;
        }
        if x + POSTER_W > CANVAS_W - 104.0 {
            more = true;
        }
        poster(
            r,
            Rect::new(x, top, POSTER_W, POSTER_H),
            Some(p),
            amount(i),
            focused == Some(i),
        );
    }
    r.set_clip(None);
    if more {
        let fade = Rect::new(CANVAS_W - 104.0, top - CLIP_PAD, 104.0, PITCH_Y);
        r.gradient_h(
            fade,
            &[(0.0, c::BASE.fade(0.0)), (0.7, c::BASE), (1.0, c::BASE)],
        );
    }
}

// ---- header -------------------------------------------------------------------------

/// Header controls sit on one line: skin `EmberTabHeader` (grouplist top 128 + 24).
pub const HEADER_Y: f32 = 152.0;
pub const HEADER_H: f32 = 48.0;
/// Segmented control: a 236x48 track holding two 40 px segments inset 4 px.
pub const TABS_W: f32 = 236.0;
const SEGMENTS: [(f32, f32); 2] = [(4.0, 118.0), (122.0, 110.0)];
pub const TAB_LABELS: [&str; 2] = ["Movies", "Shows"];

/// Movies | Shows. `selected` = the active tab; `focused` = the segment with focus.
/// Focused = solid white with dark ink; selected only = light thumb, white text;
/// neither = muted text on the track.
pub fn segmented_tabs(r: &mut Renderer, x: f32, selected: usize, focused: Option<usize>) {
    let focused = focused.filter(|_| !widgets::focus_hidden());
    let track = Rect::new(x, HEADER_Y, TABS_W, HEADER_H);
    r.fill(track, HEADER_H / 2.0, c::PILL);
    for (i, (dx, w)) in SEGMENTS.iter().enumerate() {
        let seg = Rect::new(x + dx, HEADER_Y + 4.0, *w, 40.0);
        let st = if focused == Some(i) {
            r.fill(seg, 20.0, c::PILL_ON);
            style(Weight::SemiBold, 22.0, c::INK)
        } else if selected == i {
            r.fill(seg, 20.0, c::NAV_FOCUS);
            style(Weight::SemiBold, 22.0, Color::WHITE)
        } else {
            style(Weight::Medium, 22.0, c::MUTED)
        };
        r.label(seg, TAB_LABELS[i], &st, Align::Center);
    }
}

/// Leading glyph of a [`capsule`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CapsuleIcon {
    None,
    Search,
    Chevron,
}

/// A 48 px header capsule (skin `EmberCapsuleButton`): pill track, optional search icon on
/// the left or chevron on the right; focused = solid white, dark text and icons.
pub fn capsule(
    r: &mut Renderer,
    rect: Rect,
    label: &str,
    color: Color,
    icon: CapsuleIcon,
    focused: bool,
) {
    let focused = focused && !widgets::focus_hidden();
    r.fill(
        rect,
        rect.h / 2.0,
        if focused { c::PILL_ON } else { c::PILL },
    );
    let ink = if focused { c::INK } else { color };
    let glyph = if focused { c::INK } else { c::MUTED };
    let (text_x, text_r) = match icon {
        CapsuleIcon::Search => {
            let bx = Rect::new(rect.x + 24.0, rect.y + 12.0, 24.0, 24.0);
            r.image_in(&crate::icon!("search", 24, 24), bx, 0.5, 0.5, glyph);
            (rect.x + 62.0, rect.right() - 38.0)
        }
        CapsuleIcon::Chevron => {
            let bx = Rect::new(rect.right() - 38.0, rect.y + 16.0, 16.0, 16.0);
            r.image_in(&crate::icon!("chevron", 16, 16), bx, 0.5, 0.5, glyph);
            (rect.x + 24.0, rect.right() - 44.0)
        }
        CapsuleIcon::None => (rect.x + 24.0, rect.right() - 24.0),
    };
    let st = style(Weight::Regular, 22.0, ink);
    let st = if icon == CapsuleIcon::Chevron {
        style(Weight::Medium, 22.0, ink)
    } else {
        st
    };
    r.label(
        Rect::new(text_x, rect.y, text_r - text_x, rect.h),
        label,
        &st,
        Align::Left,
    );
}

/// `12345` -> `12,345`.
pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_rows_stay_bounded() {
        // At rest: the two whole rows plus the peek row, whatever the item count.
        assert_eq!(visible_rows(0.0, 3000), 0..3);
        assert_eq!(visible_rows(100.0 * PITCH_Y, 3000), 100..103);
        // Mid-scroll: the row sliding out, the whole rows and the peek row.
        let r = visible_rows(100.5 * PITCH_Y, 3000);
        assert!(r.len() <= 4, "{r:?}");
        // The last rows: no peek row past the end.
        assert_eq!(visible_rows(298.0 * PITCH_Y, 300 * COLS), 298..300);
        assert_eq!(visible_rows(0.0, 5), 0..1);
        assert_eq!(visible_rows(0.0, 0), 0..0);
    }

    #[test]
    fn grid_scrolls_by_whole_rows() {
        let now = Instant::now();
        let mut g = Grid::new(now);
        assert_eq!(g.key(Key::Up, 100, now), GridMove::LeaveUp);
        assert_eq!(g.key(Key::Left, 100, now), GridMove::Stay);
        assert_eq!(g.key(Key::Down, 100, now), GridMove::Moved);
        assert_eq!((g.focus, g.top_row), (8, 0));
        g.key(Key::Down, 100, now);
        assert_eq!((g.focus, g.top_row), (16, 1));
        assert_eq!(g.scroll.target(), PITCH_Y);
        g.key(Key::Up, 100, now);
        assert_eq!((g.focus, g.top_row), (8, 1));
        g.key(Key::Up, 100, now);
        assert_eq!((g.focus, g.top_row), (0, 0));
    }

    #[test]
    fn grid_edges() {
        let now = Instant::now();
        let mut g = Grid::new(now);
        // 10 items: row 0 full, row 1 has 2.
        for _ in 0..7 {
            g.key(Key::Right, 10, now);
        }
        assert_eq!(g.focus, 7);
        assert_eq!(g.key(Key::Right, 10, now), GridMove::Stay);
        g.key(Key::Down, 10, now);
        assert_eq!(g.focus, 9, "short last row: its last item");
        assert_eq!(g.key(Key::Down, 10, now), GridMove::Stay);
        assert_eq!(g.key(Key::Right, 10, now), GridMove::Stay);
    }

    #[test]
    fn row_scroll_by_whole_cards() {
        assert_eq!(row_scroll_target(0.0, 7), 0.0);
        assert_eq!(row_scroll_target(0.0, 8), PITCH_X);
        assert_eq!(row_scroll_target(PITCH_X, 1), PITCH_X);
        assert_eq!(row_scroll_target(PITCH_X, 0), 0.0);
    }

    #[test]
    fn thousands_sep() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(3000), "3,000");
        assert_eq!(thousands(1234567), "1,234,567");
    }
}
