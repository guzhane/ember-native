//! Trex VOD page (SPEC §5.3): `Movies | Shows` tabs, a search capsule, `Category` and
//! `Year` filter capsules. With no search or filter: the `New releases` and `Trending this
//! week` rows of the active tab. With one: a virtualized results wall paged in lazily.
//! Geometry from skin.ember `Custom_1151_EmberTrex.xml` / `EmberTrexHeaderButtons`.
//!
//! ## App contract
//! - Fill [`TrexData`] (rows, category and year lists per tab) via [`TrexScreen::new`] /
//!   [`TrexScreen::set_data`].
//! - Search: OK on the search capsule returns `Outcome::Open(Route::Keyboard{..})`. When the
//!   keyboard returns `Command::Search(text)`, call [`TrexScreen::set_query`].
//! - Category / Year: an in-screen picker; choosing an entry changes [`TrexScreen::filter`]
//!   and returns `Changed`.
//! - After every key (and after `set_query` / `set_page`), drain
//!   [`TrexScreen::take_request`]: each [`ResultsRequest`] is one page (offset/limit) of the
//!   current filter, for the rows near the viewport that are not loaded yet. Answer each with
//!   [`TrexScreen::set_page`] (the first answer carries the total). Answers for an older
//!   filter (stale `generation`) are dropped.
//! - Back: closes the picker, then clears the active tab's search/filter (`Changed`), and
//!   only then returns `Ignored` so the shell leaves the page.
//!
//! Search text, category and year are kept per tab, as the skin does.

use std::collections::HashSet;
use std::time::Instant;

use ember_core::color::tokens as c;
use ember_core::{Key, Rect, Tween};
use ember_render::{Align, Renderer, Weight, CANVAS_H, CANVAS_W};

use crate::jellyfin::wall::{self, CapsuleIcon, Grid, GridMove, Poster, Tag};
use crate::widgets::{self, style, MARGIN};
use crate::{ItemRef, Kind, Outcome, Route, Screen, Source};

/// Items per lazily loaded page (ember-data `TrexQuery::limit` default).
pub const PAGE: usize = 64;
/// Rows beyond the visible ones to keep loaded.
const PRELOAD_ROWS: usize = 2;

// Header geometry: tabs, then search / Category / Year filling to x 1824 (12 px gaps).
const SEARCH_X: f32 = MARGIN + wall::TABS_W + 12.0;
const SEARCH_W: f32 = 1006.0;
const CAT_X: f32 = SEARCH_X + SEARCH_W + 12.0;
const CAT_W: f32 = 320.0;
const YEAR_X: f32 = CAT_X + CAT_W + 12.0;
const YEAR_W: f32 = 130.0;
// Default view: row titles at 250 / 668, cards 56 px below them.
const ROW_TITLE_Y: [f32; 2] = [250.0, 668.0];
const ROW_CARD_Y: [f32; 2] = [306.0, 724.0];
// Results: count caption at 238, wall cards from 290 (panel top 266 + 24).
const COUNT_Y: f32 = 238.0;
const RESULTS_TOP: f32 = 290.0;
// Picker
const PICK_ROW_H: f32 = 56.0;
const PICK_ROWS: usize = 10;
const PICK_Y: f32 = wall::HEADER_Y + wall::HEADER_H + 12.0;

/// A Trex VOD category (ember-data `Category`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Category {
    pub id: String,
    pub name: String,
}

/// One tab's browse data.
#[derive(Clone, Debug, Default)]
pub struct TrexTab {
    /// Trex new releases (whole rows: the app trims to a multiple of 8 when it can).
    pub new: Vec<Poster>,
    /// Trakt trending available on Trex; posters carry `Tag::Rank`.
    pub trending: Vec<Poster>,
    pub categories: Vec<Category>,
    /// Newest first.
    pub years: Vec<i32>,
}

#[derive(Clone, Debug, Default)]
pub struct TrexData {
    pub movies: TrexTab,
    pub shows: TrexTab,
    /// Source name in the Trending subtitle ("Trakt most-watched, available on Trex").
    pub vod_label: String,
}

/// The active tab's search and filters.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    pub text: String,
    pub category: Option<Category>,
    pub year: Option<i32>,
}

impl Filter {
    pub fn is_active(&self) -> bool {
        !self.text.is_empty() || self.category.is_some() || self.year.is_some()
    }
}

/// One page of the current search, shaped like ember-data's `TrexQuery`.
#[derive(Clone, Debug, PartialEq)]
pub struct TrexQuery {
    /// `Kind::Movie` or `Kind::Show`.
    pub kind: Kind,
    pub text: String,
    /// Category id.
    pub category: Option<String>,
    pub year: Option<i32>,
    pub offset: u32,
    pub limit: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResultsRequest {
    /// Echo back in [`TrexScreen::set_page`].
    pub generation: u64,
    pub query: TrexQuery,
}

/// Results of one tab's current filter: sparse, sized by the total once it is known.
struct Results {
    generation: u64,
    total: Option<usize>,
    items: Vec<Option<Poster>>,
    /// Page indices already asked for.
    requested: HashSet<usize>,
    grid: Grid,
}

impl Results {
    fn new(generation: u64, now: Instant) -> Self {
        Results {
            generation,
            total: None,
            items: Vec::new(),
            requested: HashSet::new(),
            grid: Grid::new(now),
        }
    }
    fn len(&self) -> usize {
        self.total.unwrap_or(0)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Focus {
    Tab(usize),
    Search,
    Category,
    Year,
    Row { row: usize, col: usize },
    Result(usize),
}

impl Focus {
    fn in_header(self) -> bool {
        matches!(
            self,
            Focus::Tab(_) | Focus::Search | Focus::Category | Focus::Year
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PickerKind {
    Category,
    Year,
}

/// The Category / Year list. Entry 0 clears the filter.
struct Picker {
    kind: PickerKind,
    len: usize,
    focus: usize,
    top: usize,
    scroll: Tween,
}

pub struct TrexScreen {
    data: TrexData,
    tab: usize,
    filters: [Filter; 2],
    results: [Results; 2],
    next_gen: u64,
    focus: Focus,
    prev: Focus,
    anim: Tween,
    /// Header control to return to from the content.
    header: Focus,
    row_scroll: [Tween; 2],
    picker: Option<Picker>,
    /// Gallery only: answer requests from this synthetic catalogue inside `key`.
    demo: Option<Vec<Poster>>,
}

impl TrexScreen {
    pub fn new(data: TrexData, now: Instant) -> Self {
        let mut s = TrexScreen {
            data,
            tab: 0,
            filters: [Filter::default(), Filter::default()],
            results: [Results::new(0, now), Results::new(0, now)],
            next_gen: 1,
            focus: Focus::Tab(0),
            prev: Focus::Tab(0),
            anim: Tween::fixed(1.0, now),
            header: Focus::Tab(0),
            row_scroll: [Tween::fixed(0.0, now); 2],
            picker: None,
            demo: None,
        };
        if let Some(f) = s.first_content() {
            s.focus = f;
            s.prev = f;
        }
        s
    }

    pub fn set_data(&mut self, data: TrexData, now: Instant) {
        self.data = data;
        for i in 0..2 {
            let len = self.data_tab().row(i).len();
            if let Focus::Row { row, col } = self.focus {
                if row == i && col >= len {
                    self.focus = Focus::Search;
                }
            }
            if len == 0 {
                self.row_scroll[i] = Tween::fixed(0.0, now);
            }
        }
        // Fresh data arrives on its own (art that finished downloading, a sync): an open
        // picker stays open, or the remote's next Down/OK would land on the page under it.
        // Only one whose list changed length is closed.
        let tab = self.data_tab();
        let (cats, years) = (tab.categories.len() + 1, tab.years.len() + 1);
        if let Some(p) = &self.picker {
            let len = match p.kind {
                PickerKind::Category => cats,
                PickerKind::Year => years,
            };
            if len != p.len {
                self.picker = None;
            }
        }
    }

    /// Whether the Category / Year list is open (diagnostics).
    pub fn picker_open(&self) -> bool {
        self.picker.is_some()
    }

    /// The active tab: `Kind::Movie` or `Kind::Show`.
    pub fn kind(&self) -> Kind {
        kind_of(self.tab)
    }

    /// The active tab's search and filters.
    pub fn filter(&self) -> &Filter {
        &self.filters[self.tab]
    }

    /// Text from the on-screen keyboard (`Command::Search`). Empty clears the search.
    pub fn set_query(&mut self, text: &str, now: Instant) {
        let text = text.trim().to_string();
        if self.filters[self.tab].text != text {
            self.filters[self.tab].text = text;
            self.refilter(now);
        }
    }

    /// The next page the results wall needs, if any. Marks it as requested.
    pub fn take_request(&mut self) -> Option<ResultsRequest> {
        let t = self.tab;
        if !self.filters[t].is_active() {
            return None;
        }
        let res = &mut self.results[t];
        let page = match res.total {
            None => (!res.requested.contains(&0)).then_some(0)?,
            Some(0) => return None,
            Some(total) => {
                let want = res.grid.wanted(total, PRELOAD_ROWS);
                if want.is_empty() {
                    return None;
                }
                (want.start / PAGE..=(want.end - 1) / PAGE).find(|p| {
                    let range = p * PAGE..((p + 1) * PAGE).min(total);
                    !res.requested.contains(p) && res.items[range].iter().any(|i| i.is_none())
                })?
            }
        };
        res.requested.insert(page);
        let f = &self.filters[t];
        Some(ResultsRequest {
            generation: res.generation,
            query: TrexQuery {
                kind: kind_of(t),
                text: f.text.clone(),
                category: f.category.as_ref().map(|c| c.id.clone()),
                year: f.year,
                offset: (page * PAGE) as u32,
                limit: PAGE as u32,
            },
        })
    }

    /// One page of results for request `generation`. Returns false (and ignores it) if
    /// the filter has changed since.
    pub fn set_page(
        &mut self,
        generation: u64,
        total: usize,
        offset: usize,
        items: Vec<Poster>,
        now: Instant,
    ) -> bool {
        let Some(t) = (0..2)
            .find(|&t| self.results[t].generation == generation && self.filters[t].is_active())
        else {
            return false;
        };
        let res = &mut self.results[t];
        if res.total != Some(total) {
            res.total = Some(total);
            res.items.resize(total, None);
            res.grid.clamp(total, now);
        }
        for (k, p) in items.into_iter().enumerate() {
            if let Some(slot) = res.items.get_mut(offset + k) {
                *slot = Some(p);
            }
        }
        true
    }

    /// The first page (offset 0) and the total; later pages come through `set_page`.
    pub fn set_results(
        &mut self,
        generation: u64,
        items: Vec<Poster>,
        total: usize,
        now: Instant,
    ) -> bool {
        self.set_page(generation, total, 0, items, now)
    }

    // ---- internals --------------------------------------------------------------------

    fn data_tab(&self) -> &TrexTab {
        if self.tab == 0 {
            &self.data.movies
        } else {
            &self.data.shows
        }
    }

    fn filtered(&self) -> bool {
        self.filters[self.tab].is_active()
    }

    /// New generation for the active tab's results; focus leaves a wall that is about to
    /// be replaced.
    fn refilter(&mut self, now: Instant) {
        self.results[self.tab] = Results::new(self.next_gen, now);
        self.next_gen += 1;
        if matches!(self.focus, Focus::Result(_) | Focus::Row { .. }) {
            self.set_focus(Focus::Search, now);
        }
    }

    fn first_content(&self) -> Option<Focus> {
        if self.filtered() {
            let res = &self.results[self.tab];
            (res.len() > 0).then_some(Focus::Result(res.grid.focus))
        } else {
            (0..2)
                .find(|&r| !self.data_tab().row(r).is_empty())
                .map(|row| Focus::Row { row, col: 0 })
        }
    }

    fn set_focus(&mut self, f: Focus, now: Instant) {
        if f == self.focus {
            return;
        }
        if self.focus.in_header() && !f.in_header() {
            self.header = self.focus;
        }
        self.prev = self.focus;
        self.focus = f;
        self.anim.restart(0.0, 1.0, now, widgets::FOCUS_MS);
        for (i, tw) in self.row_scroll.iter_mut().enumerate() {
            let target = match f {
                Focus::Row { row, col } if row == i => wall::row_scroll_target(tw.target(), col),
                // Rows without focus rest at their first card, as on Home.
                _ => 0.0,
            };
            tw.go(target, now, wall::SCROLL_MS);
        }
    }

    fn open_picker(&mut self, kind: PickerKind, now: Instant) {
        let tab = self.data_tab();
        let f = &self.filters[self.tab];
        let (len, cur) = match kind {
            PickerKind::Category => {
                let cur = f
                    .category
                    .as_ref()
                    .and_then(|c| tab.categories.iter().position(|x| x == c));
                (tab.categories.len() + 1, cur.map_or(0, |i| i + 1))
            }
            PickerKind::Year => {
                let cur = f.year.and_then(|y| tab.years.iter().position(|&x| x == y));
                (tab.years.len() + 1, cur.map_or(0, |i| i + 1))
            }
        };
        let top = cur
            .saturating_sub(PICK_ROWS - 1)
            .min(len.saturating_sub(PICK_ROWS));
        let scroll = Tween::fixed(top as f32 * PICK_ROW_H, now);
        self.picker = Some(Picker {
            kind,
            len,
            focus: cur,
            top,
            scroll,
        });
    }

    fn picker_label(&self, kind: PickerKind, i: usize) -> String {
        let tab = self.data_tab();
        match (kind, i) {
            (PickerKind::Category, 0) => "All categories".into(),
            (PickerKind::Year, 0) => "All years".into(),
            (PickerKind::Category, i) => tab.categories[i - 1].name.clone(),
            (PickerKind::Year, i) => tab.years[i - 1].to_string(),
        }
    }

    fn picker_key(&mut self, key: Key, now: Instant) -> Outcome {
        let Some(p) = self.picker.as_mut() else {
            return Outcome::Ignored;
        };
        match key {
            Key::Up if p.focus > 0 => p.focus -= 1,
            Key::Down if p.focus + 1 < p.len => p.focus += 1,
            Key::Back => {
                self.picker = None;
                return Outcome::Changed;
            }
            Key::Ok => {
                let (kind, i) = (p.kind, p.focus);
                self.picker = None;
                let tab = self.data_tab();
                let mut f = self.filters[self.tab].clone();
                match kind {
                    PickerKind::Category => {
                        f.category = i.checked_sub(1).map(|i| tab.categories[i].clone())
                    }
                    PickerKind::Year => f.year = i.checked_sub(1).map(|i| tab.years[i]),
                }
                if f != self.filters[self.tab] {
                    self.filters[self.tab] = f;
                    self.refilter(now);
                }
                return Outcome::Changed;
            }
            _ => return Outcome::Consumed,
        }
        if p.focus < p.top {
            p.top = p.focus;
        } else if p.focus >= p.top + PICK_ROWS {
            p.top = p.focus + 1 - PICK_ROWS;
        }
        p.scroll.go(p.top as f32 * PICK_ROW_H, now, 200);
        Outcome::Changed
    }

    fn header_key(&mut self, key: Key, now: Instant) -> Outcome {
        let order = [
            Focus::Tab(0),
            Focus::Tab(1),
            Focus::Search,
            Focus::Category,
            Focus::Year,
        ];
        let i = order.iter().position(|f| *f == self.focus).unwrap_or(0);
        match key {
            Key::Left if i > 0 => self.set_focus(order[i - 1], now),
            Key::Right if i + 1 < order.len() => self.set_focus(order[i + 1], now),
            Key::Up => return Outcome::Ignored,
            Key::Down => match self.first_content() {
                Some(f) => self.set_focus(f, now),
                None => return Outcome::Consumed,
            },
            Key::Ok => match self.focus {
                Focus::Tab(t) if t != self.tab => {
                    self.tab = t;
                    for tw in &mut self.row_scroll {
                        *tw = Tween::fixed(0.0, now);
                    }
                }
                Focus::Tab(_) => return Outcome::Consumed,
                Focus::Search => {
                    let title = if self.tab == 0 {
                        "Search movies"
                    } else {
                        "Search shows"
                    };
                    let text = self.filters[self.tab].text.clone();
                    return Outcome::Open(Route::Keyboard {
                        title: title.into(),
                        text,
                    });
                }
                Focus::Category => self.open_picker(PickerKind::Category, now),
                Focus::Year => self.open_picker(PickerKind::Year, now),
                _ => {}
            },
            _ => return wall::unhandled(key),
        }
        Outcome::Changed
    }

    fn content_key(&mut self, key: Key, now: Instant) -> Outcome {
        // Info on a poster opens Info too (skin `oninfo`).
        let key = if key == Key::Info { Key::Ok } else { key };
        match self.focus {
            Focus::Row { row, col } => {
                let len = self.data_tab().row(row).len();
                let other = !self.data_tab().row(1 - row).is_empty();
                match key {
                    Key::Ok => {
                        let item = self.data_tab().row(row)[col].item.clone();
                        return Outcome::Open(Route::Info(item));
                    }
                    Key::Left if col > 0 => self.set_focus(Focus::Row { row, col: col - 1 }, now),
                    Key::Right if col + 1 < len => {
                        self.set_focus(Focus::Row { row, col: col + 1 }, now)
                    }
                    Key::Down if row == 0 && other => {
                        self.set_focus(Focus::Row { row: 1, col: 0 }, now)
                    }
                    Key::Up if row == 1 && other => {
                        self.set_focus(Focus::Row { row: 0, col: 0 }, now)
                    }
                    Key::Up => self.set_focus(self.header, now),
                    _ => return wall::unhandled(key),
                }
                Outcome::Changed
            }
            Focus::Result(i) => {
                let res = &mut self.results[self.tab];
                if key == Key::Ok {
                    return match res.items.get(i).and_then(|p| p.as_ref()) {
                        Some(p) => Outcome::Open(Route::Info(p.item.clone())),
                        None => Outcome::Consumed,
                    };
                }
                let len = res.len();
                match res.grid.key(key, len, now) {
                    GridMove::Moved => {
                        let f = res.grid.focus;
                        self.set_focus(Focus::Result(f), now);
                    }
                    GridMove::LeaveUp => self.set_focus(self.header, now),
                    GridMove::Stay => return wall::unhandled(key),
                }
                Outcome::Changed
            }
            _ => Outcome::Ignored,
        }
    }

    /// Gallery stand-in for the app's data layer.
    fn serve_demo(&mut self, now: Instant) {
        let Some(demo) = self.demo.take() else { return };
        while let Some(req) = self.take_request() {
            let q = &req.query;
            let needle = q.text.to_lowercase();
            let hits: Vec<&Poster> = demo
                .iter()
                .enumerate()
                .filter(|(i, p)| {
                    (needle.is_empty() || p.title.to_lowercase().contains(&needle))
                        && q.year.is_none_or(|y| demo_year(*i) == y)
                })
                .map(|(_, p)| p)
                .collect();
            let off = q.offset as usize;
            let page = hits
                .iter()
                .skip(off)
                .take(q.limit as usize)
                .map(|p| (*p).clone())
                .collect();
            self.set_page(req.generation, hits.len(), off, page, now);
        }
        self.demo = Some(demo);
    }

    // ---- drawing ----------------------------------------------------------------------

    fn draw_header(&self, r: &mut Renderer) {
        let f = if self.picker.is_some() {
            None
        } else {
            Some(self.focus)
        };
        let tab_focus = match f {
            Some(Focus::Tab(i)) => Some(i),
            _ => None,
        };
        wall::segmented_tabs(r, MARGIN, self.tab, tab_focus);
        let filter = &self.filters[self.tab];
        let y = wall::HEADER_Y;
        let h = wall::HEADER_H;
        let (q, qc) = if filter.text.is_empty() {
            (
                if self.tab == 0 {
                    "Search movies"
                } else {
                    "Search shows"
                }
                .to_string(),
                c::WATCHED,
            )
        } else {
            (filter.text.clone(), c::TEXT2)
        };
        let search = Rect::new(SEARCH_X, y, SEARCH_W, h);
        wall::capsule(
            r,
            search,
            &q,
            qc,
            CapsuleIcon::Search,
            f == Some(Focus::Search),
        );
        let (cat, cc) = match &filter.category {
            Some(cat) => (cat.name.clone(), c::TEXT2),
            None => ("Category".to_string(), c::MUTED),
        };
        let open = self.picker.as_ref().map(|p| p.kind);
        let cat_r = Rect::new(CAT_X, y, CAT_W, h);
        wall::capsule(
            r,
            cat_r,
            &cat,
            cc,
            CapsuleIcon::Chevron,
            f == Some(Focus::Category),
        );
        let (year, yc) = match filter.year {
            Some(yv) => (yv.to_string(), c::TEXT2),
            None => ("Year".to_string(), c::MUTED),
        };
        let year_r = Rect::new(YEAR_X, y, YEAR_W, h);
        wall::capsule(
            r,
            year_r,
            &year,
            yc,
            CapsuleIcon::Chevron,
            f == Some(Focus::Year),
        );
        // The capsule a picker hangs from stays lit while it is open.
        if let Some(k) = open {
            let rect = if k == PickerKind::Category {
                cat_r
            } else {
                year_r
            };
            r.ring(rect, h / 2.0, 2.0, c::NAV_FOCUS);
        }
    }

    fn draw_rows(&self, r: &mut Renderer, now: Instant) {
        let tab = self.data_tab();
        let title = style(Weight::SemiBold, 28.0, c::TEXT);
        let titles = ["New releases", "Trending this week"];
        let (focus, prev, anim) = (self.focus, self.prev, &self.anim);
        for row in 0..2 {
            let items = tab.row(row);
            if items.is_empty() {
                continue;
            }
            let tr = Rect::new(MARGIN, ROW_TITLE_Y[row], 1200.0, 36.0);
            let w = r.label(tr, titles[row], &title, Align::Left);
            if row == 1 {
                let label = if self.data.vod_label.is_empty() {
                    "Trex"
                } else {
                    &self.data.vod_label
                };
                let sub = format!("Trakt most-watched, available on {label}");
                let sr = Rect::new(MARGIN + w + 16.0, ROW_TITLE_Y[row] + 3.0, 900.0, 36.0);
                r.label(sr, &sub, &style(Weight::Regular, 18.0, c::DIM), Align::Left);
            }
            let focused = match focus {
                Focus::Row { row: fr, col } if fr == row && self.picker.is_none() => Some(col),
                _ => None,
            };
            wall::draw_row(
                r,
                ROW_CARD_Y[row],
                items,
                self.row_scroll[row].get(now),
                |col| widgets::focus_amount(&focus, &prev, &Focus::Row { row, col }, anim, now),
                focused,
            );
        }
        if tab.new.is_empty() && tab.trending.is_empty() {
            let st = style(Weight::Regular, 24.0, c::DIM);
            r.label(
                Rect::new(MARGIN, ROW_TITLE_Y[0], 1200.0, 48.0),
                "Nothing to browse yet",
                &st,
                Align::Left,
            );
        }
    }

    fn draw_results(&self, r: &mut Renderer, now: Instant) {
        let res = &self.results[self.tab];
        let count = match res.total {
            None => "Searching…".to_string(),
            Some(0) => "No results   ·   Press Back to clear".to_string(),
            Some(1) => "1 result   ·   Press Back to clear".to_string(),
            Some(n) => format!("{} results   ·   Press Back to clear", wall::thousands(n)),
        };
        let cr = Rect::new(MARGIN, COUNT_Y, 1200.0, 36.0);
        r.label(
            cr,
            &count,
            &style(Weight::Regular, 20.0, c::DIM),
            Align::Left,
        );
        let (focus, prev, anim) = (self.focus, self.prev, &self.anim);
        let focused = match focus {
            Focus::Result(i) if self.picker.is_none() => Some(i),
            _ => None,
        };
        wall::draw_grid(
            r,
            RESULTS_TOP,
            &res.grid,
            res.len(),
            |i| res.items.get(i).and_then(|p| p.as_ref()),
            |i| widgets::focus_amount(&focus, &prev, &Focus::Result(i), anim, now),
            focused,
            now,
        );
    }

    fn draw_picker(&self, r: &mut Renderer, p: &Picker, now: Instant) {
        // Dim the page below the header; the list hangs under its capsule, right-aligned.
        let below = PICK_Y - 12.0;
        r.fill(
            Rect::new(0.0, below, CANVAS_W, CANVAS_H - below),
            0.0,
            c::DIM_BG,
        );
        let (right, w) = match p.kind {
            PickerKind::Category => (CAT_X + CAT_W, 420.0),
            PickerKind::Year => (YEAR_X + YEAR_W, 260.0),
        };
        let rows = p.len.min(PICK_ROWS);
        let panel = Rect::new(right - w, PICK_Y, w, rows as f32 * PICK_ROW_H + 16.0);
        r.fill(panel, 16.0, c::CARD);
        let list = Rect::new(panel.x, panel.y + 8.0, panel.w, rows as f32 * PICK_ROW_H);
        r.set_clip(Some(list));
        let scroll = p.scroll.get(now);
        let first = (scroll / PICK_ROW_H).floor() as usize;
        let current = {
            let f = &self.filters[self.tab];
            let tab = self.data_tab();
            match p.kind {
                PickerKind::Category => f
                    .category
                    .as_ref()
                    .and_then(|c| tab.categories.iter().position(|x| x == c))
                    .map_or(0, |i| i + 1),
                PickerKind::Year => f
                    .year
                    .and_then(|y| tab.years.iter().position(|&x| x == y))
                    .map_or(0, |i| i + 1),
            }
        };
        for i in first..(first + rows + 1).min(p.len) {
            let y = list.y + i as f32 * PICK_ROW_H - scroll;
            let row = Rect::new(list.x + 8.0, y + 2.0, list.w - 16.0, PICK_ROW_H - 4.0);
            let focused = i == p.focus && !widgets::focus_hidden();
            let selected = i == current;
            let color = if focused {
                c::INK
            } else if selected {
                c::ACCENT
            } else {
                c::TEXT2
            };
            if focused {
                r.fill(row, 12.0, c::PILL_ON);
            }
            let weight = if focused || selected {
                Weight::SemiBold
            } else {
                Weight::Regular
            };
            let st = style(weight, 22.0, color);
            let label = self.picker_label(p.kind, i);
            let text = Rect::new(row.x + 20.0, row.y, row.w - 64.0, row.h);
            r.label(text, &label, &st, Align::Left);
            if selected {
                let bx = Rect::new(row.right() - 40.0, row.y, 20.0, row.h);
                r.image_in(&crate::icon!("check", 16, 16), bx, 0.5, 0.5, color);
            }
        }
        r.set_clip(None);
    }
}

impl TrexTab {
    fn row(&self, i: usize) -> &[Poster] {
        if i == 0 {
            &self.new
        } else {
            &self.trending
        }
    }
}

fn kind_of(tab: usize) -> Kind {
    if tab == 0 {
        Kind::Movie
    } else {
        Kind::Show
    }
}

impl Screen for TrexScreen {
    fn key(&mut self, key: Key, now: Instant) -> Outcome {
        let out = if self.picker.is_some() {
            self.picker_key(key, now)
        } else if key == Key::Back {
            if self.filtered() {
                self.filters[self.tab] = Filter::default();
                self.refilter(now);
                self.set_focus(Focus::Search, now);
                Outcome::Changed
            } else {
                Outcome::Ignored
            }
        } else if self.focus.in_header() {
            self.header_key(key, now)
        } else {
            self.content_key(key, now)
        };
        self.serve_demo(now);
        out
    }

    fn animating(&self, now: Instant) -> bool {
        self.anim.active(now)
            || self.row_scroll.iter().any(|t| t.active(now))
            || self.results[self.tab].grid.scroll.active(now)
            || self.picker.as_ref().is_some_and(|p| p.scroll.active(now))
    }

    fn draw(&self, r: &mut Renderer, now: Instant) {
        if self.filtered() {
            self.draw_results(r, now);
        } else {
            self.draw_rows(r, now);
        }
        self.draw_header(r);
        // The dim starts just below the header, so the capsule the list hangs from stays lit.
        if let Some(p) = &self.picker {
            self.draw_picker(r, p, now);
        }
    }

    fn page(&self) -> Option<widgets::Page> {
        Some(widgets::Page::Trex)
    }
}

// ---- sample data ------------------------------------------------------------------------

/// Mockup Trex posters (`img/tx<n>.jpg`) and their titles.
pub(crate) const SAMPLE_ART: [(u32, &str); 16] = [
    (0, "Verity"),
    (1, "The Odyssey"),
    (2, "Primetime"),
    (3, "Resident Evil"),
    (4, "Fall 2: Deadpoint"),
    (5, "By Any Means"),
    (7, "Spider-Man: Brand New Day"),
    (9, "Runner"),
    (20, "Gentle Monster"),
    (23, "Heartland"),
    (21, "Yoh Bestie"),
    (26, "Sacrifice"),
    (22, "Guarding Stars"),
    (24, "Possible Love"),
    (27, "Animals"),
    (25, "Seriously Single Too"),
];

const CATEGORIES: [&str; 16] = [
    "Action",
    "Animation",
    "Comedy",
    "Crime",
    "Documentary",
    "Drama",
    "Family",
    "Fantasy",
    "Horror",
    "Romance",
    "Science Fiction",
    "Thriller",
    "Turkish Cinema",
    "4K Ultra HD",
    "Netflix Originals",
    "Apple TV+ Originals",
];

const DEMO_TOTAL: usize = 3000;

fn demo_year(i: usize) -> i32 {
    2026 - ((i / 16) % 40) as i32
}

fn sample_poster(art_dir: &str, kind: Kind, i: usize, k: usize, tag: Tag) -> Poster {
    let (n, t) = SAMPLE_ART[k % SAMPLE_ART.len()];
    Poster {
        item: ItemRef {
            source: Source::Trex,
            kind,
            id: format!("tx-{i}"),
        },
        title: t.to_string(),
        image: format!("{art_dir}/tx{n}.jpg"),
        watched: false,
        tag,
    }
}

fn sample_tab(art_dir: &str, kind: Kind, shift: usize) -> TrexTab {
    // 16 per row: two screens' worth, so the rows scroll and show the right-edge fade.
    let new = (0..16)
        .map(|i| sample_poster(art_dir, kind, i, i + shift, Tag::None))
        .collect();
    let trending = (0..16)
        .map(|i| {
            sample_poster(
                art_dir,
                kind,
                100 + i,
                i + 8 + shift,
                Tag::Rank(i as u32 + 1),
            )
        })
        .collect();
    let categories = CATEGORIES
        .iter()
        .enumerate()
        .map(|(i, n)| Category {
            id: format!("c{i}"),
            name: n.to_string(),
        })
        .collect();
    TrexTab {
        new,
        trending,
        categories,
        years: (1950..=2026).rev().collect(),
    }
}

pub fn sample_data(art_dir: &str) -> TrexData {
    TrexData {
        movies: sample_tab(art_dir, Kind::Movie, 0),
        shows: sample_tab(art_dir, Kind::Show, 4),
        vod_label: "Trex".into(),
    }
}

/// The gallery screen. It answers its own result requests from 3,000 synthetic titles
/// (Category / Year / search text all filter them), so the results wall can be browsed
/// with `--keys`.
pub fn sample(art_dir: &str) -> Box<dyn Screen> {
    let mut s = TrexScreen::new(sample_data(art_dir), Instant::now());
    s.demo = Some(
        (0..DEMO_TOTAL)
            .map(|i| sample_poster(art_dir, Kind::Movie, 1000 + i, i, Tag::None))
            .collect(),
    );
    Box::new(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> (TrexScreen, Instant) {
        let now = Instant::now();
        (TrexScreen::new(sample_data("/x"), now), now)
    }

    fn keys(s: &mut TrexScreen, ks: &[Key], now: Instant) -> Outcome {
        let mut last = Outcome::Ignored;
        for k in ks {
            last = s.key(*k, now);
        }
        last
    }

    #[test]
    fn rows_and_header_navigation() {
        let (mut s, now) = screen();
        assert_eq!(s.focus, Focus::Row { row: 0, col: 0 });
        assert_eq!(s.key(Key::Down, now), Outcome::Changed);
        assert_eq!(s.focus, Focus::Row { row: 1, col: 0 });
        keys(&mut s, &[Key::Right, Key::Right, Key::Up], now);
        assert_eq!(
            s.focus,
            Focus::Row { row: 0, col: 0 },
            "entering a row starts at its first card"
        );
        s.key(Key::Up, now);
        assert_eq!(s.focus, Focus::Tab(0));
        assert_eq!(s.key(Key::Up, now), Outcome::Ignored);
        assert_eq!(s.key(Key::Back, now), Outcome::Ignored);
        keys(&mut s, &[Key::Right, Key::Right], now);
        assert_eq!(s.focus, Focus::Search);
        s.key(Key::Down, now);
        s.key(Key::Up, now);
        assert_eq!(
            s.focus,
            Focus::Search,
            "Up returns to the header control you left"
        );
    }

    #[test]
    fn shell_keys_pass_through() {
        let (mut s, now) = screen();
        assert_eq!(s.key(Key::Home, now), Outcome::Ignored, "row");
        assert_eq!(s.key(Key::Left, now), Outcome::Consumed, "edge");
        s.key(Key::Up, now);
        assert_eq!(s.key(Key::Home, now), Outcome::Ignored, "header");
        assert_eq!(s.key(Key::Menu, now), Outcome::Ignored);
        s.set_query("x", now);
        let req = s.take_request().unwrap();
        s.set_results(
            req.generation,
            vec![sample_poster("/x", Kind::Movie, 0, 0, Tag::None)],
            1,
            now,
        );
        s.key(Key::Down, now);
        assert_eq!(s.focus, Focus::Result(0));
        assert_eq!(s.key(Key::PlayPause, now), Outcome::Ignored, "wall");
        assert!(matches!(
            s.key(Key::Info, now),
            Outcome::Open(Route::Info(_))
        ));
    }

    #[test]
    fn row_ok_opens_info() {
        let (mut s, now) = screen();
        match keys(&mut s, &[Key::Right, Key::Ok], now) {
            Outcome::Open(Route::Info(item)) => assert_eq!(item.id, "tx-1"),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn search_opens_keyboard_and_query_pages_lazily() {
        let (mut s, now) = screen();
        let o = keys(&mut s, &[Key::Up, Key::Right, Key::Right, Key::Ok], now);
        assert_eq!(
            o,
            Outcome::Open(Route::Keyboard {
                title: "Search movies".into(),
                text: String::new()
            })
        );
        assert!(s.take_request().is_none());
        s.set_query("  odyssey ", now);
        assert_eq!(s.filter().text, "odyssey");
        let req = s.take_request().expect("first page");
        assert_eq!(
            (req.query.offset, req.query.limit, req.query.kind),
            (0, 64, Kind::Movie)
        );
        assert!(s.take_request().is_none(), "in flight");
        // 3000 results; first page arrives.
        let page: Vec<Poster> = (0..64)
            .map(|i| sample_poster("/x", Kind::Movie, i, i, Tag::None))
            .collect();
        assert!(s.set_page(req.generation, 3000, 0, page, now));
        // Visible rows (2) + 2 preload = 32 items: all in page 0.
        assert!(s.take_request().is_none());
        s.key(Key::Down, now);
        assert_eq!(s.focus, Focus::Result(0));
        for _ in 0..8 {
            s.key(Key::Down, now);
        }
        let req2 = s.take_request().expect("next page as the wall scrolls");
        assert_eq!(req2.query.offset, 64);
        assert_eq!(req2.generation, req.generation);
        // Unloaded slot: OK does nothing.
        for _ in 0..20 {
            s.key(Key::Down, now);
        }
        assert_eq!(s.key(Key::Ok, now), Outcome::Consumed);
    }

    #[test]
    fn stale_pages_are_dropped() {
        let (mut s, now) = screen();
        s.set_query("a", now);
        let old = s.take_request().unwrap();
        s.set_query("b", now);
        let new = s.take_request().unwrap();
        assert_ne!(old.generation, new.generation);
        assert!(!s.set_page(old.generation, 10, 0, vec![], now));
        assert!(s.set_results(new.generation, vec![], 0, now));
        assert_eq!(s.results[0].total, Some(0));
    }

    #[test]
    fn picker_selects_and_back_ladder() {
        let (mut s, now) = screen();
        keys(
            &mut s,
            &[Key::Up, Key::Right, Key::Right, Key::Right, Key::Right],
            now,
        );
        assert_eq!(s.focus, Focus::Year);
        s.key(Key::Ok, now);
        assert!(s.picker.is_some());
        assert_eq!(s.key(Key::Left, now), Outcome::Consumed);
        // Back closes the picker without changing anything.
        assert_eq!(s.key(Key::Back, now), Outcome::Changed);
        assert!(s.picker.is_none() && !s.filter().is_active());
        // Pick 2025 (entry 0 = All years, 1 = 2026, 2 = 2025).
        keys(&mut s, &[Key::Ok, Key::Down, Key::Down, Key::Ok], now);
        assert_eq!(s.filter().year, Some(2025));
        assert_eq!(s.focus, Focus::Year);
        let req = s.take_request().unwrap();
        assert_eq!(req.query.year, Some(2025));
        let items: Vec<Poster> = (0..40)
            .map(|i| sample_poster("/x", Kind::Movie, i, i, Tag::None))
            .collect();
        s.set_results(req.generation, items, 40, now);
        s.key(Key::Down, now);
        assert_eq!(s.focus, Focus::Result(0));
        // Reopening starts on the current value.
        // Back: clears the filter (focus to search), then leaves.
        assert_eq!(s.key(Key::Back, now), Outcome::Changed);
        assert!(!s.filter().is_active());
        assert_eq!(s.focus, Focus::Search);
        assert_eq!(s.key(Key::Back, now), Outcome::Ignored);
    }

    #[test]
    fn fresh_data_keeps_an_open_picker() {
        let (mut s, now) = screen();
        s.focus = Focus::Category;
        keys(&mut s, &[Key::Ok, Key::Down], now);
        assert_eq!(s.picker.as_ref().map(|p| p.focus), Some(1));
        // Art arriving re-maps the page with the same lists: still open, same entry.
        s.set_data(sample_data("/x"), now);
        assert_eq!(s.picker.as_ref().map(|p| p.focus), Some(1));
        assert_eq!(s.key(Key::Down, now), Outcome::Changed);
        assert_eq!(s.picker.as_ref().map(|p| p.focus), Some(2));
        // A list that changed length closes it.
        let mut d = sample_data("/x");
        d.movies.categories.pop();
        s.set_data(d, now);
        assert!(s.picker.is_none());
    }

    #[test]
    fn picker_opens_on_current_value_and_scrolls() {
        let (mut s, now) = screen();
        s.filters[0].year = Some(1960);
        s.focus = Focus::Year;
        s.key(Key::Ok, now);
        let p = s.picker.as_ref().unwrap();
        assert_eq!(p.focus, 2026 - 1960 + 1);
        assert!(p.focus >= p.top && p.focus < p.top + PICK_ROWS);
        // Entry 0 clears it.
        for _ in 0..100 {
            s.key(Key::Up, now);
        }
        assert_eq!(s.picker.as_ref().unwrap().top, 0);
        s.key(Key::Ok, now);
        assert_eq!(s.filter().year, None);
    }

    #[test]
    fn filters_are_per_tab() {
        let (mut s, now) = screen();
        s.set_query("x", now);
        s.focus = Focus::Tab(1);
        s.key(Key::Ok, now);
        assert_eq!(s.kind(), Kind::Show);
        assert!(!s.filter().is_active());
        assert!(s.take_request().is_none());
        assert_eq!(s.key(Key::Back, now), Outcome::Ignored);
    }

    #[test]
    fn demo_serves_three_thousand() {
        let now = Instant::now();
        let mut s = TrexScreen::new(sample_data("/x"), now);
        s.demo = Some(
            (0..DEMO_TOTAL)
                .map(|i| sample_poster("/x", Kind::Movie, i, i, Tag::None))
                .collect(),
        );
        // Category picker -> first category: all 3000 match.
        keys(
            &mut s,
            &[
                Key::Up,
                Key::Right,
                Key::Right,
                Key::Right,
                Key::Ok,
                Key::Down,
                Key::Ok,
            ],
            now,
        );
        assert_eq!(s.results[0].total, Some(3000));
        s.key(Key::Down, now);
        for _ in 0..300 {
            s.key(Key::Down, now);
        }
        let res = &s.results[0];
        assert_eq!(res.grid.focus, 2400);
        assert!(res.items[2400].is_some(), "pages follow the focus");
        let loaded = res.items.iter().filter(|p| p.is_some()).count();
        assert!(
            loaded < 3000,
            "only pages near the path were fetched: {loaded}"
        );
    }
}
