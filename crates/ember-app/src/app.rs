//! Home's UI state and focus engine: which thing is focused, how keys move it, and the
//! tweens that follow. Pure state: no GL, no window, so it can be driven by scripted keys.
//! The shell (`shell.rs`) owns page switching; Home reports what OK asks for as an
//! ember-ui [`Outcome`].

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ember_core::{Key, Tween};
use ember_ui::{Outcome, PlayRequest, Route};

use crate::sample::{HomeData, RowKind};

// ---- Home layout (canvas px; from design/index.html and skin.ember Home.xml) ----------
pub const MARGIN: f32 = 96.0;
/// Top of the row stack with the spotlight showing.
pub const ROWS_REST_Y: f32 = 770.0;
/// Top of the row stack once it has slid up over the spotlight.
pub const ROWS_BROWSE_Y: f32 = 136.0;
/// Row title box, then the gap to the cards.
pub const ROW_HEAD: f32 = 52.0;
pub const ROW_GAP: f32 = 28.0;
pub const LAND_W: f32 = 340.0;
pub const LAND_H: f32 = 191.0;
pub const POSTER_W: f32 = 191.0;
pub const POSTER_H: f32 = 287.0;
pub const CARD_GAP: f32 = 28.0;

pub const NAV_LABELS: [&str; 4] = ["Home", "Jellyfin", "Trex", "Live TV"];
/// Nav index of the settings gear.
pub const NAV_GEAR: usize = 4;

const FOCUS_MS: u64 = 120;
const SPOT_CYCLE: Duration = Duration::from_secs(10);

#[allow(dead_code)] // Home is the only page this state drives; the shell owns the rest.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Home = 0,
    Jellyfin = 1,
    Trex = 2,
    Live = 3,
}

/// The single focused thing on screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Focus {
    /// Top menu: 0..=3 are pages, `NAV_GEAR` is the settings gear.
    Nav(usize),
    /// The whole spotlight hero.
    Spot,
    /// A card in a Home row.
    Item { row: usize, col: usize },
}

pub struct App {
    pub data: HomeData,
    pub page: Page,
    pub focus: Focus,
    pub prev_focus: Focus,
    /// 0 -> 1 after each focus move; drives the 1.03 scale in and out.
    pub focus_anim: Tween,
    pub spot: usize,
    pub spot_prev: usize,
    /// The current crossfade comes from the idle auto-cycle (not a key).
    spot_auto: bool,
    /// 0 -> 1 crossfade from `spot_prev` to `spot`.
    pub spot_fade: Tween,
    next_cycle: Instant,
    /// 0 = spotlight showing, 1 = rows slid up over a dimmed backdrop.
    pub browse: Tween,
    /// Top of the row stack.
    pub rows_slide: Tween,
    /// Vertical scroll inside the row stack (whole rows).
    pub rows_scroll: Tween,
    /// Horizontal scroll per row.
    pub row_scroll: Vec<Tween>,
    /// "OK Details & play" hint, shown while the spotlight has focus.
    pub hint: Tween,
    clock: String,
    /// Set by the first key: until then, new data may move focus to where Home rests.
    touched: bool,
}

impl App {
    pub fn new(data: HomeData, now: Instant) -> Self {
        let rows = data.rows.len();
        let mut app = App {
            data,
            page: Page::Home,
            focus: Focus::Spot,
            prev_focus: Focus::Spot,
            focus_anim: Tween::fixed(1.0, now),
            spot: 0,
            spot_prev: 0,
            spot_auto: false,
            spot_fade: Tween::fixed(1.0, now),
            next_cycle: now + SPOT_CYCLE,
            browse: Tween::fixed(0.0, now),
            rows_slide: Tween::fixed(ROWS_REST_Y, now),
            rows_scroll: Tween::fixed(0.0, now),
            row_scroll: vec![Tween::fixed(0.0, now); rows],
            hint: Tween::fixed(1.0, now),
            clock: local_hhmm(),
            touched: false,
        };
        app.focus = app.home_focus();
        app.prev_focus = app.focus;
        app
    }

    /// Where focus rests on Home: the spotlight, else the first row, else the menu.
    fn home_focus(&self) -> Focus {
        if !self.data.spots.is_empty() {
            Focus::Spot
        } else if self.data.rows.iter().any(|r| !r.items.is_empty()) {
            Focus::Item { row: 0, col: 0 }
        } else {
            Focus::Nav(Page::Home as usize)
        }
    }

    /// New data from the store (sync finished, art arrived). Focus, the spotlight index and
    /// the row scrolls are kept where they still exist.
    pub fn set_data(&mut self, data: HomeData, now: Instant) {
        self.data = data;
        let rows = self.data.rows.len();
        self.row_scroll.resize(rows, Tween::fixed(0.0, now));
        let n = self.data.spots.len();
        if self.spot >= n {
            self.spot = 0;
        }
        if self.spot_prev >= n {
            self.spot_prev = self.spot;
        }
        let valid = |f: Focus, d: &HomeData| match f {
            Focus::Nav(_) => true,
            Focus::Spot => !d.spots.is_empty(),
            Focus::Item { row, col } => d.rows.get(row).is_some_and(|r| col < r.items.len()),
        };
        if !self.touched && self.focus != self.home_focus() {
            // Started empty (first sync): the spotlight takes focus once it exists.
            self.focus = self.home_focus();
            self.prev_focus = self.focus;
        }
        if !valid(self.focus, &self.data) {
            let f = match self.focus {
                Focus::Item { row, .. } => self
                    .data
                    .rows
                    .get(row)
                    .filter(|r| !r.items.is_empty())
                    .map(|r| Focus::Item {
                        row,
                        col: r.items.len() - 1,
                    })
                    .unwrap_or_else(|| self.home_focus()),
                _ => self.home_focus(),
            };
            self.focus = f;
            self.prev_focus = f;
            self.focus_anim = Tween::fixed(1.0, now);
        }
        if !valid(self.prev_focus, &self.data) {
            self.prev_focus = self.focus;
        }
        // Re-run the scroll targets for the (possibly moved) focus.
        let f = self.focus;
        self.focus = Focus::Nav(usize::MAX);
        self.set_focus(f, now);
        self.focus_anim = Tween::fixed(1.0, now);
        self.prev_focus = f;
    }

    /// Focus the spotlight (or the first row without one): entering Home.
    pub fn focus_home(&mut self, now: Instant) {
        let f = self.home_focus();
        self.set_focus(f, now);
    }

    /// The focused top-menu entry, if the menu has focus.
    pub fn nav_focus(&self) -> Option<usize> {
        match self.focus {
            Focus::Nav(i) => Some(i),
            _ => None,
        }
    }

    pub fn clock(&self) -> &str {
        &self.clock
    }

    // ---- row geometry ---------------------------------------------------------------

    pub fn row_height(&self, row: usize) -> f32 {
        match self.data.rows[row].kind {
            RowKind::Landscape => ROW_HEAD + LAND_H + 12.0 + 28.0,
            RowKind::Poster => ROW_HEAD + POSTER_H + 10.0 + 26.0,
        }
    }

    /// Offset of `row` from the top of the row stack.
    pub fn row_top(&self, row: usize) -> f32 {
        (0..row).map(|r| self.row_height(r) + ROW_GAP).sum()
    }

    pub fn card_size(&self, row: usize) -> (f32, f32) {
        match self.data.rows[row].kind {
            RowKind::Landscape => (LAND_W, LAND_H),
            RowKind::Poster => (POSTER_W, POSTER_H),
        }
    }

    /// True while focus is in a row below the first (the skin's `EmberHomeBrowse`).
    fn browsing(&self) -> bool {
        matches!(self.focus, Focus::Item { row, .. } if row >= 1)
    }

    // ---- input ----------------------------------------------------------------------

    /// Handle one key. OK on the top menu is the shell's (it switches pages); everything
    /// else is answered here: `Changed` when focus moved, `Open(Info)` for OK on the
    /// spotlight or a card, `Play` for Play/Pause on a Continue Watching card.
    pub fn key(&mut self, key: Key, now: Instant) -> Outcome {
        self.next_cycle = now + SPOT_CYCLE;
        self.touched = true;
        let before = (self.focus, self.spot);
        let out = match self.focus {
            Focus::Nav(i) => {
                self.key_nav(i, key, now);
                None
            }
            Focus::Spot => self.key_spot(key, now),
            Focus::Item { row, col } => self.key_item(row, col, key, now),
        };
        match out {
            Some(o) => o,
            None if before != (self.focus, self.spot) => Outcome::Changed,
            None => Outcome::Consumed,
        }
    }

    fn key_nav(&mut self, i: usize, key: Key, now: Instant) {
        match key {
            Key::Left if i > 0 => self.set_focus(Focus::Nav(i - 1), now),
            Key::Right if i < NAV_GEAR => self.set_focus(Focus::Nav(i + 1), now),
            Key::Down | Key::Back => {
                let f = self.home_focus();
                if !matches!(f, Focus::Nav(_)) {
                    self.set_focus(f, now);
                }
            }
            _ => {}
        }
    }

    fn key_spot(&mut self, key: Key, now: Instant) -> Option<Outcome> {
        let n = self.data.spots.len();
        match key {
            Key::Left if n > 1 => self.show_spot((self.spot + n - 1) % n, now),
            Key::Right if n > 1 => self.show_spot((self.spot + 1) % n, now),
            Key::Up => self.set_focus(Focus::Nav(Page::Home as usize), now),
            Key::Down if self.data.rows.iter().any(|r| !r.items.is_empty()) => {
                self.set_focus(Focus::Item { row: 0, col: 0 }, now)
            }
            Key::Ok | Key::Info => {
                let item = self.data.spots.get(self.spot)?.item.clone()?;
                return Some(Outcome::Open(Route::Info(item)));
            }
            _ => {}
        }
        None
    }

    fn key_item(&mut self, row: usize, col: usize, key: Key, now: Instant) -> Option<Outcome> {
        let len = self.data.rows[row].items.len();
        match key {
            Key::Ok | Key::Info => {
                let item = self.data.rows[row].items.get(col)?.item.clone()?;
                return Some(Outcome::Open(Route::Info(item)));
            }
            Key::PlayPause => {
                let card = self.data.rows[row].items.get(col)?;
                let (item, resume) = card.play.clone()?;
                return Some(Outcome::Play(PlayRequest { item, resume }));
            }
            Key::Left if col > 0 => self.set_focus(Focus::Item { row, col: col - 1 }, now),
            Key::Right if col + 1 < len => self.set_focus(Focus::Item { row, col: col + 1 }, now),
            // Entering a row always starts at its first card, as the skin does.
            Key::Up if row > 0 => self.set_focus(
                Focus::Item {
                    row: row - 1,
                    col: 0,
                },
                now,
            ),
            Key::Up | Key::Back | Key::Home if !self.data.spots.is_empty() => {
                self.set_focus(Focus::Spot, now)
            }
            Key::Up => self.set_focus(Focus::Nav(Page::Home as usize), now),
            Key::Down if row + 1 < self.data.rows.len() => self.set_focus(
                Focus::Item {
                    row: row + 1,
                    col: 0,
                },
                now,
            ),
            _ => {}
        }
        None
    }

    fn show_spot(&mut self, i: usize, now: Instant) {
        self.spot_auto = false;
        self.spot_prev = self.spot;
        self.spot = i;
        self.spot_fade.restart(0.0, 1.0, now, 500);
    }

    fn set_focus(&mut self, f: Focus, now: Instant) {
        if f == self.focus {
            return;
        }
        self.prev_focus = self.focus;
        self.focus = f;
        self.focus_anim.restart(0.0, 1.0, now, FOCUS_MS);
        self.hint
            .go(if f == Focus::Spot { 1.0 } else { 0.0 }, now, 200);

        let browsing = self.browsing();
        self.browse.go(if browsing { 1.0 } else { 0.0 }, now, 300);
        self.rows_slide
            .go(if browsing { ROWS_BROWSE_Y } else { ROWS_REST_Y }, now, 320);

        // Scroll the stack by whole rows until the focused row fits under the top menu.
        let mut scroll = 0.0;
        if let Focus::Item { row, .. } = f {
            if browsing {
                let avail = ember_render::CANVAS_H - ROWS_BROWSE_Y - 24.0;
                let bottom = self.row_top(row) + self.row_height(row);
                let first = (0..=row)
                    .find(|&k| bottom - self.row_top(k) <= avail)
                    .unwrap_or(row);
                scroll = self.row_top(first);
            }
        }
        self.rows_scroll.go(scroll, now, 260);

        for (r, tw) in self.row_scroll.iter_mut().enumerate() {
            // Rows without focus rest at their first card.
            let mut target = 0.0;
            if let Focus::Item { row, col } = f {
                if row == r {
                    let (w, _) = match self.data.rows[r].kind {
                        RowKind::Landscape => (LAND_W, LAND_H),
                        RowKind::Poster => (POSTER_W, POSTER_H),
                    };
                    let view = ember_render::CANVAS_W - 2.0 * MARGIN;
                    // Scroll by whole cards, so the left edge always starts on a card.
                    let pitch = w + CARD_GAP;
                    let (left, right) = (col as f32 * pitch, col as f32 * pitch + w);
                    target = tw.target();
                    if left < target {
                        target = left;
                    }
                    if right > target + view {
                        target = ((right - view) / pitch).ceil() * pitch;
                    }
                }
            }
            tw.go(target, now, 220);
        }
    }

    // ---- time -----------------------------------------------------------------------

    /// Advance timers (spotlight auto-cycle, clock). Returns true if a redraw is needed.
    pub fn tick(&mut self, now: Instant) -> bool {
        let mut changed = false;
        if now >= self.next_cycle {
            self.next_cycle = now + SPOT_CYCLE;
            let n = self.data.spots.len();
            if self.cycling() && n > 1 {
                self.show_spot((self.spot + 1) % n, now);
                self.spot_auto = true;
                changed = true;
            }
        }
        let clock = local_hhmm();
        if clock != self.clock {
            self.clock = clock;
            changed = true;
        }
        changed
    }

    /// Restart the spotlight auto-cycle from `now` (the display just woke from standby: the
    /// overdue step must not fire the moment the owner looks).
    pub fn rearm(&mut self, now: Instant) {
        self.next_cycle = now + SPOT_CYCLE;
    }

    /// The clock alone, while another page is showing (no spotlight cycling then).
    pub fn tick_clock(&mut self) -> bool {
        let clock = local_hhmm();
        if clock != self.clock {
            self.clock = clock;
            true
        } else {
            false
        }
    }

    fn cycling(&self) -> bool {
        self.page == Page::Home && !self.browsing()
    }

    /// True while any tween is still moving: the loop keeps drawing frames only then.
    pub fn animating(&self, now: Instant) -> bool {
        self.focus_anim.active(now)
            || self.spot_fade.active(now)
            || self.browse.active(now)
            || self.rows_slide.active(now)
            || self.rows_scroll.active(now)
            || self.hint.active(now)
            || self.row_scroll.iter().any(|t| t.active(now))
    }

    /// True when the spotlight's auto-cycle crossfade is the only thing moving (idle):
    /// a slow opacity change that looks the same at half the frame rate, which halves its
    /// CPU and GPU cost.
    pub fn only_crossfading(&self, now: Instant) -> bool {
        self.spot_auto
            && self.spot_fade.active(now)
            && !(self.focus_anim.active(now)
                || self.browse.active(now)
                || self.rows_slide.active(now)
                || self.rows_scroll.active(now)
                || self.hint.active(now)
                || self.row_scroll.iter().any(|t| t.active(now)))
    }

    /// When the loop must wake up next with no input: the next spotlight step or the
    /// next minute on the clock, whichever is sooner.
    pub fn next_deadline(&self, now: Instant) -> Instant {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let minute = now + Duration::from_secs(60 - secs % 60) + Duration::from_millis(50);
        if self.cycling() {
            minute.min(self.next_cycle.max(now))
        } else {
            minute
        }
    }
}

/// Local wall-clock time as `HH:MM`.
fn local_hhmm() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> (App, Instant) {
        let now = Instant::now();
        (App::new(crate::sample::home("unused"), now), now)
    }

    fn press(app: &mut App, now: Instant, keys: &[Key]) {
        for k in keys {
            app.key(*k, now);
        }
    }

    #[test]
    fn starts_on_spotlight_and_walks_down_the_rows() {
        let (mut a, now) = app();
        assert_eq!(a.focus, Focus::Spot);
        press(&mut a, now, &[Key::Down]);
        assert_eq!(a.focus, Focus::Item { row: 0, col: 0 });
        assert_eq!(a.browse.target(), 0.0, "first row sits under the spotlight");
        press(&mut a, now, &[Key::Right, Key::Right, Key::Down]);
        assert_eq!(
            a.focus,
            Focus::Item { row: 1, col: 0 },
            "entering a row resets to its first card"
        );
        assert_eq!(a.browse.target(), 1.0);
        assert_eq!(a.rows_slide.target(), ROWS_BROWSE_Y);
    }

    #[test]
    fn no_dead_ends() {
        let (mut a, now) = app();
        // Past the last row and the last card nothing moves, and Back returns to the spotlight.
        press(&mut a, now, &[Key::Down; 10]);
        assert_eq!(a.focus, Focus::Item { row: 2, col: 0 });
        press(&mut a, now, &[Key::Right; 40]);
        assert_eq!(
            a.focus,
            Focus::Item {
                row: 2,
                col: a.data.rows[2].items.len() - 1
            }
        );
        press(&mut a, now, &[Key::Back]);
        assert_eq!(a.focus, Focus::Spot);
        assert_eq!(a.rows_slide.target(), ROWS_REST_Y);
        press(&mut a, now, &[Key::Up, Key::Left, Key::Up]);
        assert_eq!(a.focus, Focus::Nav(0));
    }

    #[test]
    fn spotlight_steps_wrap_and_auto_cycle() {
        let (mut a, now) = app();
        press(&mut a, now, &[Key::Left]);
        assert_eq!(a.spot, a.data.spots.len() - 1);
        press(&mut a, now, &[Key::Right]);
        assert_eq!(a.spot, 0);
        assert!(!a.tick(now + Duration::from_secs(9)) || a.spot == 0);
        a.tick(now + Duration::from_secs(11));
        assert_eq!(a.spot, 1, "auto-cycles 10 s after the last key");
    }

    #[test]
    fn nav_ok_is_the_shells_and_back_returns_to_the_spotlight() {
        let (mut a, now) = app();
        press(&mut a, now, &[Key::Up, Key::Right]);
        assert_eq!(a.nav_focus(), Some(1));
        assert_eq!(a.key(Key::Ok, now), Outcome::Consumed);
        press(&mut a, now, &[Key::Back]);
        assert_eq!(a.focus, Focus::Spot);
    }

    #[test]
    fn set_data_clamps_focus_and_rows() {
        let (mut a, now) = app();
        press(&mut a, now, &[Key::Down, Key::Down, Key::Down]);
        press(&mut a, now, &[Key::Right; 5]);
        let mut d = crate::sample::home("unused");
        d.rows.truncate(1);
        d.spots.truncate(1);
        a.set_data(d, now);
        assert_eq!(a.row_scroll.len(), 1);
        assert_eq!(a.focus, Focus::Spot);
        a.set_data(HomeData::default(), now);
        assert_eq!(a.focus, Focus::Nav(0));
        assert!(a.key(Key::Down, now) == Outcome::Consumed);
    }

    #[test]
    fn scrolled_stack_shows_whole_rows() {
        let (mut a, now) = app();
        press(&mut a, now, &[Key::Down, Key::Down, Key::Down]);
        assert_eq!(a.focus, Focus::Item { row: 2, col: 0 });
        assert_eq!(
            a.rows_scroll.target(),
            a.row_top(1),
            "row 1 becomes the top row"
        );
    }

    #[test]
    fn rows_scroll_by_whole_cards() {
        let (mut a, now) = app();
        press(&mut a, now, &[Key::Down, Key::Down]);
        press(&mut a, now, &[Key::Right; 12]);
        let pitch = POSTER_W + CARD_GAP;
        let scroll = a.row_scroll[1].target();
        assert!(scroll > 0.0);
        assert_eq!(scroll % pitch, 0.0, "left edge lands on a card");
        press(&mut a, now, &[Key::Left; 20]);
        assert_eq!(a.row_scroll[1].target(), 0.0);
    }

    #[test]
    fn idle_after_animations_settle() {
        let (mut a, now) = app();
        press(&mut a, now, &[Key::Down, Key::Down]);
        assert!(a.animating(now + Duration::from_millis(50)));
        assert!(!a.animating(now + Duration::from_secs(1)));
    }
}
