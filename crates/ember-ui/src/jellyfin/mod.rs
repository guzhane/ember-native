//! Jellyfin page (SPEC §5.2): `Movies | Shows` tabs over a full-width virtualized poster
//! wall in whole rows, newest added first, with watched and NEW tags. Geometry from
//! skin.ember `Custom_1150_EmberJellyfin.xml` (wall top 226, cards from y 250) and the
//! mockup `#jellyfin` frame.
//!
//! Keys: Left/Right/Up/Down move in the wall; Up from its first row goes to the tabs, Up
//! from the tabs is `Ignored` (the shell takes focus to the top menu). On the tabs,
//! Left/Right move focus and OK switches tab. OK on a poster opens Info. Back is always
//! `Ignored`: the page has nothing to clear.

pub mod wall;

use std::time::Instant;

use ember_core::color::tokens as c;
use ember_core::{Key, Rect, Tween};
use ember_render::{Align, Renderer, Weight, CANVAS_W};

use crate::widgets::{self, style, MARGIN};
use crate::{ItemRef, Kind, Outcome, Route, Screen, Source};
use wall::{Grid, GridMove, Poster, Tag};

/// First card row of the wall (skin panel top 226 + 24 item inset).
const WALL_TOP: f32 = 250.0;

/// What the app fills from `ember-data` (`Store::jellyfin_wall`), already sorted.
#[derive(Clone, Debug, Default)]
pub struct JellyfinData {
    pub movies: Vec<Poster>,
    pub shows: Vec<Poster>,
    /// Sort order shown right of the tabs, e.g. "Newest added first".
    pub sort_label: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Focus {
    Tab(usize),
    Item(usize),
}

pub struct JellyfinScreen {
    data: JellyfinData,
    /// 0 = Movies, 1 = Shows.
    tab: usize,
    /// One wall state per tab, so switching back keeps your place.
    grids: [Grid; 2],
    focus: Focus,
    prev: Focus,
    anim: Tween,
}

impl JellyfinScreen {
    pub fn new(data: JellyfinData, now: Instant) -> Self {
        let mut s = JellyfinScreen {
            data,
            tab: 0,
            grids: [Grid::new(now), Grid::new(now)],
            focus: Focus::Tab(0),
            prev: Focus::Tab(0),
            anim: Tween::fixed(1.0, now),
        };
        if !s.items(0).is_empty() {
            s.focus = Focus::Item(0);
            s.prev = s.focus;
        }
        s
    }

    /// Replace the library (after a background sync). Focus and scroll are kept where
    /// possible.
    pub fn set_data(&mut self, data: JellyfinData, now: Instant) {
        self.data = data;
        for t in 0..2 {
            let len = self.items(t).len();
            self.grids[t].clamp(len, now);
        }
        if matches!(self.focus, Focus::Item(_)) {
            if self.items(self.tab).is_empty() {
                self.focus = Focus::Tab(self.tab);
            } else {
                self.focus = Focus::Item(self.grids[self.tab].focus);
            }
        }
    }

    /// The active tab: `Kind::Movie` or `Kind::Show`.
    pub fn kind(&self) -> Kind {
        if self.tab == 0 {
            Kind::Movie
        } else {
            Kind::Show
        }
    }

    fn items(&self, tab: usize) -> &[Poster] {
        if tab == 0 {
            &self.data.movies
        } else {
            &self.data.shows
        }
    }

    fn set_focus(&mut self, f: Focus, now: Instant) {
        if f != self.focus {
            self.prev = self.focus;
            self.focus = f;
            self.anim.restart(0.0, 1.0, now, widgets::FOCUS_MS);
        }
    }

    fn caption(&self) -> String {
        let n = self.items(self.tab).len();
        let noun = match (self.tab, n) {
            (0, 1) => "movie",
            (0, _) => "movies",
            (_, 1) => "show",
            _ => "shows",
        };
        let count = format!("{} {noun}", wall::thousands(n));
        if self.data.sort_label.is_empty() {
            count
        } else {
            format!("{} · {count}", self.data.sort_label)
        }
    }
}

impl Screen for JellyfinScreen {
    fn key(&mut self, key: Key, now: Instant) -> Outcome {
        // Info on a poster opens Info too (skin `oninfo`).
        let key = if key == Key::Info && matches!(self.focus, Focus::Item(_)) {
            Key::Ok
        } else {
            key
        };
        match self.focus {
            Focus::Tab(i) => match key {
                Key::Left if i > 0 => self.set_focus(Focus::Tab(i - 1), now),
                Key::Right if i < 1 => self.set_focus(Focus::Tab(i + 1), now),
                Key::Ok if i != self.tab => {
                    self.tab = i;
                    return Outcome::Changed;
                }
                Key::Ok => return Outcome::Consumed,
                Key::Down if !self.items(self.tab).is_empty() => {
                    let f = self.grids[self.tab].focus;
                    self.set_focus(Focus::Item(f), now);
                }
                Key::Up | Key::Back => return Outcome::Ignored,
                _ => return wall::unhandled(key),
            },
            Focus::Item(i) => {
                let len = self.items(self.tab).len();
                match key {
                    Key::Ok => {
                        return match self.items(self.tab).get(i) {
                            Some(p) => Outcome::Open(Route::Info(p.item.clone())),
                            None => Outcome::Consumed,
                        };
                    }
                    Key::Back => return Outcome::Ignored,
                    _ => {}
                }
                match self.grids[self.tab].key(key, len, now) {
                    GridMove::Moved => {
                        let f = self.grids[self.tab].focus;
                        self.set_focus(Focus::Item(f), now);
                    }
                    GridMove::LeaveUp => self.set_focus(Focus::Tab(self.tab), now),
                    GridMove::Stay => return wall::unhandled(key),
                }
            }
        }
        Outcome::Changed
    }

    fn animating(&self, now: Instant) -> bool {
        self.anim.active(now) || self.grids[self.tab].scroll.active(now)
    }

    fn draw(&self, r: &mut Renderer, now: Instant) {
        let items = self.items(self.tab);
        let focused = match self.focus {
            Focus::Item(i) => Some(i),
            Focus::Tab(_) => None,
        };
        let (focus, prev, anim) = (self.focus, self.prev, &self.anim);
        wall::draw_grid(
            r,
            WALL_TOP,
            &self.grids[self.tab],
            items.len(),
            |i| items.get(i),
            |i| widgets::focus_amount(&focus, &prev, &Focus::Item(i), anim, now),
            focused,
            now,
        );

        let tab_focus = match self.focus {
            Focus::Tab(i) => Some(i),
            Focus::Item(_) => None,
        };
        wall::segmented_tabs(r, MARGIN, self.tab, tab_focus);
        let cap = Rect::new(
            CANVAS_W - MARGIN - 800.0,
            wall::HEADER_Y,
            800.0,
            wall::HEADER_H,
        );
        r.label(
            cap,
            &self.caption(),
            &style(Weight::Regular, 20.0, c::DIM),
            Align::Right,
        );
        if items.is_empty() {
            let st = style(Weight::Regular, 24.0, c::DIM);
            let what = if self.tab == 0 {
                "No movies in the library yet"
            } else {
                "No shows in the library yet"
            };
            r.label(
                Rect::new(MARGIN, WALL_TOP, 1200.0, 48.0),
                what,
                &st,
                Align::Left,
            );
        }
    }

    fn page(&self) -> Option<widgets::Page> {
        Some(widgets::Page::Jellyfin)
    }
}

const MOVIES: [&str; 16] = [
    "Tokyo Story",
    "The Rules of the Game",
    "8½",
    "Citizen Kane",
    "Vertigo",
    "Other Mommy",
    "Resident Evil",
    "Never After Dark",
    "Coyote vs. Acme",
    "The Babadook",
    "Camp Miasma",
    "Moana",
    "Mārama",
    "Practical Magic",
    "The Witches",
    "The Invite",
];
const SEEN: [usize; 8] = [3, 6, 7, 9, 11, 13, 14, 15];

/// The mockup wall: 133 movies (its caption), and a 2,400-title Shows tab built from the
/// Trex art to exercise virtualization.
pub fn sample_data(art_dir: &str) -> JellyfinData {
    let movies = (0..133)
        .map(|i| {
            let k = i % MOVIES.len();
            Poster {
                item: ItemRef {
                    source: Source::Jellyfin,
                    kind: Kind::Movie,
                    id: format!("jf-m{i}"),
                },
                title: MOVIES[k].to_string(),
                image: format!("{art_dir}/jf{k}.jpg"),
                watched: SEEN.contains(&k) || i >= 16 && i % 3 == 0,
                tag: if i < 5 { Tag::New } else { Tag::None },
            }
        })
        .collect();
    let shows = (0..2400)
        .map(|i| {
            let (n, t) = crate::trex::SAMPLE_ART[i % crate::trex::SAMPLE_ART.len()];
            Poster {
                item: ItemRef {
                    source: Source::Jellyfin,
                    kind: Kind::Show,
                    id: format!("jf-s{i}"),
                },
                title: t.to_string(),
                image: format!("{art_dir}/tx{n}.jpg"),
                watched: i % 5 == 2,
                tag: if i < 3 { Tag::New } else { Tag::None },
            }
        })
        .collect();
    JellyfinData {
        movies,
        shows,
        sort_label: "Newest added first".into(),
    }
}

pub fn sample(art_dir: &str) -> Box<dyn Screen> {
    Box::new(JellyfinScreen::new(sample_data(art_dir), Instant::now()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> (JellyfinScreen, Instant) {
        let now = Instant::now();
        (JellyfinScreen::new(sample_data("/x"), now), now)
    }

    #[test]
    fn starts_on_first_poster_and_opens_info() {
        let (mut s, now) = screen();
        assert_eq!(s.focus, Focus::Item(0));
        match s.key(Key::Ok, now) {
            Outcome::Open(Route::Info(item)) => assert_eq!(item.id, "jf-m0"),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn up_goes_to_tabs_then_to_the_shell() {
        let (mut s, now) = screen();
        s.key(Key::Down, now);
        assert_eq!(s.key(Key::Up, now), Outcome::Changed);
        assert_eq!(s.focus, Focus::Item(0));
        assert_eq!(s.key(Key::Up, now), Outcome::Changed);
        assert_eq!(s.focus, Focus::Tab(0));
        assert_eq!(s.key(Key::Up, now), Outcome::Ignored);
        assert_eq!(s.key(Key::Back, now), Outcome::Ignored);
    }

    #[test]
    fn back_is_ignored_in_the_wall() {
        let (mut s, now) = screen();
        s.key(Key::Down, now);
        assert_eq!(s.key(Key::Back, now), Outcome::Ignored);
    }

    #[test]
    fn shell_keys_pass_through() {
        let (mut s, now) = screen();
        assert_eq!(s.key(Key::Home, now), Outcome::Ignored);
        assert_eq!(
            s.key(Key::Left, now),
            Outcome::Consumed,
            "edge arrows are swallowed"
        );
        assert!(matches!(
            s.key(Key::Info, now),
            Outcome::Open(Route::Info(_))
        ));
        s.key(Key::Up, now);
        assert_eq!(s.key(Key::Home, now), Outcome::Ignored);
        assert_eq!(s.key(Key::PlayPause, now), Outcome::Ignored);
    }

    #[test]
    fn tabs_switch_on_ok_and_keep_each_wall() {
        let (mut s, now) = screen();
        s.key(Key::Right, now);
        s.key(Key::Down, now);
        assert_eq!(s.focus, Focus::Item(9));
        s.key(Key::Up, now);
        s.key(Key::Up, now);
        s.key(Key::Right, now);
        assert_eq!(s.focus, Focus::Tab(1));
        assert_eq!(s.tab, 0, "focus alone does not switch");
        assert_eq!(s.key(Key::Ok, now), Outcome::Changed);
        assert_eq!(s.kind(), Kind::Show);
        assert_eq!(s.key(Key::Ok, now), Outcome::Consumed, "already on Shows");
        s.key(Key::Down, now);
        assert_eq!(s.focus, Focus::Item(0));
        // Deep into 2,400 shows: only a couple of rows are ever drawn.
        for _ in 0..200 {
            s.key(Key::Down, now);
        }
        let g = &s.grids[1];
        assert_eq!(g.focus, 200 * 8);
        assert_eq!(g.top_row, 199);
        assert!(wall::visible_rows(g.scroll.target(), 2400).len() <= 3);
    }

    #[test]
    fn caption_counts() {
        let (s, _) = screen();
        assert_eq!(s.caption(), "Newest added first · 133 movies");
    }
}
