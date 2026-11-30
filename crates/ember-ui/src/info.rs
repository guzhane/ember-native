//! Unified Info page for movies and shows (SPEC §5.5), Jellyfin and Trex alike.
//!
//! Layout follows skin.ember's `EmberInfoBody` / `Custom_1153_EmberInfo.xml` and the
//! mockup's Info frame: dimmed backdrop + scrims, clearlogo (or title), the 2-line meta
//! row, a 3-line plot, the action row at y 621, and below it either the Cast & Crew row
//! (movies: always) or, for shows, the season pills + episode row. On shows, focusing the
//! `Cast` button swaps the seasons/episodes for the cast row (ticket T094); moving off it
//! restores them. The cast row itself is never focusable.

use std::time::Instant;

use ember_core::color::tokens as c;
use ember_core::{Color, Key, Rect, Tween};
use ember_render::{Align, Fit, ImageReq, Renderer, Weight, CANVAS_H, CANVAS_W};

use crate::widgets::{self, focus_amount, focus_ring, style, FOCUS_MS, LAND_H, LAND_W, MARGIN};
use crate::{Command, ItemRef, Kind, Outcome, PlayRequest, Screen, Source};

// ---- view model ------------------------------------------------------------------------

/// MDBList ratings, preformatted (`7.8`, `92%`); empty when unknown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ratings {
    pub imdb: String,
    /// Rotten Tomatoes critics.
    pub rt: String,
    /// Rotten Tomatoes audience ("popcorn").
    pub aud: String,
}

/// One cast member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    /// Character name.
    pub role: String,
    /// Headshot path or URL; empty draws the plain disc.
    pub image: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EpisodeView {
    pub item: ItemRef,
    pub season: i32,
    pub episode: i32,
    pub title: String,
    /// 16:9 thumbnail.
    pub thumb: String,
    pub duration_secs: i64,
    pub watched: bool,
    pub resume_secs: i64,
    /// 0..1 played; drawn as the amber bar.
    pub progress: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SeasonView {
    pub number: i32,
    /// `Season 1`, `Specials`.
    pub label: String,
    /// May be empty until loaded; see [`InfoScreen::set_episodes`].
    pub episodes: Vec<EpisodeView>,
}

/// What a show's Play button starts.
#[derive(Clone, Debug, PartialEq)]
pub struct NextUp {
    pub item: ItemRef,
    pub season: i32,
    pub episode: i32,
    pub resume_secs: i64,
}

/// Everything the Info page shows. `item.kind` decides movie vs show layout.
#[derive(Clone, Debug, PartialEq)]
pub struct InfoView {
    pub item: ItemRef,
    pub title: String,
    pub year: Option<i32>,
    /// Movie runtime; also drives `Ends HH:MM`. 0 = unknown (no runtime, no Ends).
    pub runtime_mins: i64,
    /// Genres, first two or three, joined with `, `.
    pub genres: String,
    pub ratings: Ratings,
    /// `1080p · Dolby Atmos 5.1`; empty puts the source icon at the end of line 1.
    pub fileinfo: String,
    pub plot: String,
    /// 16:9 fanart; empty shows the poster on the right instead.
    pub backdrop: String,
    pub logo: String,
    pub poster: String,
    pub watched: bool,
    /// Movies: resume point (0 = from the start).
    pub resume_secs: i64,
    pub in_my_list: bool,
    /// Shows: the episode Play starts; `None` hides Play until it is known.
    pub next_up: Option<NextUp>,
    pub seasons: Vec<SeasonView>,
    /// `Directed by …` / `Created by …`, above the cast discs.
    pub crew: String,
    pub cast: Vec<Person>,
}

impl InfoView {
    fn is_show(&self) -> bool {
        self.item.kind == Kind::Show
    }

    /// Line 1 text: `2023 · 2h 11m · Drama, Thriller · Ends 22:41`.
    fn meta(&self, clock_mins: Option<u32>) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(y) = self.year {
            parts.push(y.to_string());
        }
        if self.is_show() {
            match self.seasons.len() {
                0 => {}
                1 => parts.push("1 season".into()),
                n => parts.push(format!("{n} seasons")),
            }
        } else if self.runtime_mins > 0 {
            parts.push(fmt_duration(self.runtime_mins * 60));
        }
        if !self.genres.is_empty() {
            parts.push(self.genres.clone());
        }
        if let Some(ends) = self.ends(clock_mins) {
            parts.push(ends);
        }
        parts.join(" · ")
    }

    /// `Ends HH:MM`: now + what is left of the movie.
    fn ends(&self, clock_mins: Option<u32>) -> Option<String> {
        let now = clock_mins?;
        if self.is_show() || self.runtime_mins <= 0 {
            return None;
        }
        let left = (self.runtime_mins * 60 - self.resume_secs.max(0)).max(0);
        let left_mins = (left + 59) / 60;
        let t = (now as i64 + left_mins).rem_euclid(24 * 60);
        Some(format!("Ends {:02}:{:02}", t / 60, t % 60))
    }

    fn play_label(&self) -> String {
        if self.is_show() {
            match &self.next_up {
                Some(n) => {
                    let verb = if n.resume_secs > 0 { "Resume" } else { "Play" };
                    format!("{verb} S{} · E{}", n.season, n.episode)
                }
                None => "Play".into(),
            }
        } else if self.resume_secs > 0 {
            "Resume".into()
        } else {
            "Play".into()
        }
    }

    fn play_request(&self) -> Option<PlayRequest> {
        let resume = |s: i64| (s > 0).then_some(s as f64);
        if self.is_show() {
            let n = self.next_up.as_ref()?;
            Some(PlayRequest {
                item: n.item.clone(),
                resume: resume(n.resume_secs),
            })
        } else {
            Some(PlayRequest {
                item: self.item.clone(),
                resume: resume(self.resume_secs),
            })
        }
    }
}

/// `2h 11m` / `45m`.
fn fmt_duration(secs: i64) -> String {
    let mins = (secs.max(0) + 30) / 60;
    let (h, m) = (mins / 60, mins % 60);
    if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

// ---- screen ----------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Btn {
    Play,
    Mark,
    Cast,
    MyList,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Focus {
    Button(Btn),
    /// The selected season pill (index into `seasons`).
    Season(usize),
    /// Index into the selected season's episodes.
    Episode(usize),
}

const BTN_Y: f32 = 621.0;
const BTN_H: f32 = 66.0;
const BTN_GAP: f32 = 22.0;
const META_Y: f32 = 378.0;
const PLOT_Y: f32 = 476.0;
const SEASON_Y: f32 = 730.0;
const SEASON_W: f32 = 150.0;
const SEASON_STEP: f32 = 164.0;
const EP_Y: f32 = 800.0;
const EP_STEP: f32 = 368.0;
/// Episode cards fully on screen at once (96 + 4 * 368 + 340 = 1908).
const EP_VISIBLE: usize = 5;
const CAST_Y: f32 = 724.0;
const CAST_STEP: f32 = 192.0;
const CAST_DISC: f32 = 168.0;
const SWAP_MS: u64 = 200;
const SCROLL_MS: u64 = 220;
/// Season pills in view (the skin's list is 1200 wide); more scroll with the selection.
const SEASONS_VISIBLE: usize = 7;

/// Arrows and OK stop here (Info has no top menu to hand them to); other keys go to the
/// shell (Home, Menu, Info, Stop).
fn unhandled(key: Key) -> Outcome {
    match key {
        Key::Up | Key::Down | Key::Left | Key::Right | Key::Ok | Key::PlayPause => {
            Outcome::Consumed
        }
        _ => Outcome::Ignored,
    }
}

pub struct InfoScreen {
    view: InfoView,
    focus: Focus,
    prev: Focus,
    anim: Tween,
    /// Last focused action button: Up from the seasons returns there.
    last_btn: Btn,
    season: usize,
    episode: usize,
    /// First visible episode (fractional while scrolling).
    scroll: Tween,
    /// Shows: 0 = seasons/episodes, 1 = cast row (while `Cast` is focused).
    swap: Tween,
    clock_mins: Option<u32>,
}

impl InfoScreen {
    pub fn new(view: InfoView, now: Instant) -> Self {
        let mut s = InfoScreen {
            view,
            focus: Focus::Button(Btn::Play),
            prev: Focus::Button(Btn::Play),
            anim: Tween::fixed(1.0, now),
            last_btn: Btn::Play,
            season: 0,
            episode: 0,
            scroll: Tween::fixed(0.0, now),
            swap: Tween::fixed(0.0, now),
            clock_mins: None,
        };
        // Shows open on the next-up episode's season, with that episode in view.
        if let Some(n) = s.view.next_up.clone() {
            if let Some(si) = s.view.seasons.iter().position(|x| x.number == n.season) {
                s.season = si;
                s.episode = s.view.seasons[si]
                    .episodes
                    .iter()
                    .position(|e| e.item == n.item || e.episode == n.episode)
                    .unwrap_or(0);
            }
        }
        s.scroll = Tween::fixed(s.scroll_target(), now);
        let first = s.buttons().first().copied().unwrap_or(Btn::MyList);
        s.focus = Focus::Button(first);
        s.prev = s.focus;
        s.last_btn = first;
        s
    }

    pub fn view(&self) -> &InfoView {
        &self.view
    }

    pub fn focus(&self) -> Focus {
        self.focus
    }

    /// Swap in a re-read view (art that finished downloading, Trakt cast and logo) and keep
    /// focus where it is; focus whose target is gone falls back to the first button.
    pub fn set_view(&mut self, view: InfoView, now: Instant) {
        self.view = view;
        let seasons = self.view.seasons.len();
        let (season, episode) = (self.season, self.episode);
        self.season = self.season.min(seasons.saturating_sub(1));
        let eps = self.episodes().len();
        self.episode = self.episode.min(eps.saturating_sub(1));
        let btns = self.buttons();
        let first = btns.first().copied().unwrap_or(Btn::MyList);
        let keep = match self.focus {
            Focus::Button(b) => btns.contains(&b),
            Focus::Season(_) => seasons > 0,
            Focus::Episode(_) => eps > 0,
        };
        self.focus = match self.focus {
            _ if !keep => Focus::Button(first),
            Focus::Season(_) => Focus::Season(self.season),
            Focus::Episode(_) => Focus::Episode(self.episode),
            f => f,
        };
        if !keep {
            self.prev = self.focus;
            self.swap = Tween::fixed(0.0, now);
        }
        if !btns.contains(&self.last_btn) {
            self.last_btn = first;
        }
        if (season, episode) != (self.season, self.episode) {
            self.scroll = Tween::fixed(self.scroll_target(), now);
        }
    }

    /// Wall clock (local time) for `Ends HH:MM`. The app calls this when the minute
    /// changes; returns true if the page needs a redraw.
    pub fn set_clock(&mut self, hour: u32, minute: u32) -> bool {
        let m = Some((hour % 24) * 60 + minute % 60);
        let changed = m != self.clock_mins;
        self.clock_mins = m;
        changed && self.view.ends(m).is_some()
    }

    /// Late-arriving episodes for one season (by season number).
    pub fn set_episodes(&mut self, season: i32, episodes: Vec<EpisodeView>, now: Instant) {
        let Some(si) = self.view.seasons.iter().position(|s| s.number == season) else {
            return;
        };
        self.view.seasons[si].episodes = episodes;
        if si == self.season {
            let n = self.episodes().len();
            if self.episode >= n {
                self.episode = n.saturating_sub(1);
            }
            if n == 0 && matches!(self.focus, Focus::Episode(_)) {
                self.move_to(Focus::Season(self.season), now);
            } else if let Focus::Episode(_) = self.focus {
                self.focus = Focus::Episode(self.episode);
            }
            self.scroll = Tween::fixed(self.scroll_target(), now);
        }
    }

    /// Visible action buttons, left to right.
    pub fn buttons(&self) -> Vec<Btn> {
        let v = &self.view;
        let mut out = Vec::with_capacity(4);
        if v.play_request().is_some() {
            out.push(Btn::Play);
        }
        out.push(Btn::Mark);
        // Movies always show their cast row, so a Cast button there would do nothing.
        if v.is_show() && !v.cast.is_empty() {
            out.push(Btn::Cast);
        }
        out.push(Btn::MyList);
        out
    }

    fn btn_label(&self, b: Btn) -> String {
        match b {
            Btn::Play => self.view.play_label(),
            Btn::Mark if self.view.watched => "Mark unwatched".into(),
            Btn::Mark => "Mark watched".into(),
            Btn::Cast => "Cast".into(),
            Btn::MyList if self.view.in_my_list => "In My List".into(),
            Btn::MyList => "Add to My List".into(),
        }
    }

    fn episodes(&self) -> &[EpisodeView] {
        self.view
            .seasons
            .get(self.season)
            .map_or(&[], |s| s.episodes.as_slice())
    }

    fn has_seasons(&self) -> bool {
        self.view.is_show() && !self.view.seasons.is_empty()
    }

    fn first_season(&self) -> usize {
        (self.season + 1).saturating_sub(SEASONS_VISIBLE)
    }

    fn scroll_target(&self) -> f32 {
        let n = self.episodes().len();
        let max = n.saturating_sub(EP_VISIBLE);
        self.episode.saturating_sub(2).min(max) as f32
    }

    fn move_to(&mut self, f: Focus, now: Instant) {
        if f == self.focus {
            return;
        }
        self.prev = self.focus;
        self.focus = f;
        self.anim.restart(0.0, 1.0, now, FOCUS_MS);
        if let Focus::Button(b) = f {
            self.last_btn = b;
        }
        let cast = f == Focus::Button(Btn::Cast);
        self.swap.go(if cast { 1.0 } else { 0.0 }, now, SWAP_MS);
    }

    fn key_button(&mut self, b: Btn, key: Key, now: Instant) -> Outcome {
        let btns = self.buttons();
        let i = btns.iter().position(|x| *x == b).unwrap_or(0);
        match key {
            Key::Left if i > 0 => {
                self.move_to(Focus::Button(btns[i - 1]), now);
                Outcome::Changed
            }
            Key::Right if i + 1 < btns.len() => {
                self.move_to(Focus::Button(btns[i + 1]), now);
                Outcome::Changed
            }
            // T094: Down on Cast stays on Cast.
            Key::Down if b != Btn::Cast && self.has_seasons() => {
                self.move_to(Focus::Season(self.season), now);
                Outcome::Changed
            }
            Key::Ok | Key::PlayPause if b == Btn::Play => self
                .view
                .play_request()
                .map_or(Outcome::Consumed, Outcome::Play),
            Key::Ok => self.activate(b),
            _ => unhandled(key),
        }
    }

    fn activate(&mut self, b: Btn) -> Outcome {
        let item = self.view.item.clone();
        match b {
            Btn::Mark => {
                let watched = !self.view.watched;
                self.view.watched = watched;
                if watched {
                    self.view.resume_secs = 0;
                }
                if self.view.is_show() {
                    for e in self
                        .view
                        .seasons
                        .iter_mut()
                        .flat_map(|s| s.episodes.iter_mut())
                    {
                        e.watched = watched;
                        if watched {
                            e.resume_secs = 0;
                            e.progress = 0.0;
                        }
                    }
                    if let (true, Some(n)) = (watched, self.view.next_up.as_mut()) {
                        n.resume_secs = 0;
                    }
                }
                Outcome::Command(Command::SetWatched { item, watched })
            }
            Btn::MyList => {
                let on = !self.view.in_my_list;
                self.view.in_my_list = on;
                Outcome::Command(Command::SetMyList { item, on })
            }
            Btn::Cast | Btn::Play => Outcome::Consumed,
        }
    }

    fn key_season(&mut self, key: Key, now: Instant) -> Outcome {
        let n = self.view.seasons.len();
        let pick = |s: &mut Self, si: usize| {
            s.season = si;
            s.episode = 0;
            s.scroll = Tween::fixed(0.0, now);
            s.move_to(Focus::Season(si), now);
            Outcome::Changed
        };
        match key {
            Key::Left if self.season > 0 => pick(self, self.season - 1),
            Key::Right if self.season + 1 < n => pick(self, self.season + 1),
            Key::Up => {
                self.move_to(Focus::Button(self.last_btn), now);
                Outcome::Changed
            }
            Key::Down | Key::Ok if !self.episodes().is_empty() => {
                self.move_to(Focus::Episode(self.episode), now);
                Outcome::Changed
            }
            _ => unhandled(key),
        }
    }

    fn key_episode(&mut self, i: usize, key: Key, now: Instant) -> Outcome {
        let n = self.episodes().len();
        let go = |s: &mut Self, j: usize| {
            s.episode = j;
            s.move_to(Focus::Episode(j), now);
            let t = s.scroll_target();
            s.scroll.go(t, now, SCROLL_MS);
            Outcome::Changed
        };
        match key {
            Key::Left if i > 0 => go(self, i - 1),
            Key::Right if i + 1 < n => go(self, i + 1),
            Key::Up => {
                self.move_to(Focus::Season(self.season), now);
                Outcome::Changed
            }
            Key::Ok | Key::PlayPause => match self.episodes().get(i) {
                Some(e) => Outcome::Play(PlayRequest {
                    item: e.item.clone(),
                    resume: (e.resume_secs > 0).then_some(e.resume_secs as f64),
                }),
                None => Outcome::Consumed,
            },
            _ => unhandled(key),
        }
    }

    // ---- drawing -------------------------------------------------------------------

    fn draw_backdrop(&self, r: &mut Renderer) {
        let full = Rect::new(0.0, 0.0, CANVAS_W, CANVAS_H);
        let v = &self.view;
        let has_bg = !v.backdrop.is_empty();
        if has_bg {
            let req = ImageReq::file(&v.backdrop, 1920, 1080, Fit::Cover { fx: 50, fy: 40 });
            r.image(&req, full, 0.0, Color::WHITE);
        }
        let b = |a: f32| c::BASE.fade(a);
        // No backdrop: the large poster on the right (shows: under the bottom scrim).
        let poster = !has_bg && !v.poster.is_empty();
        if poster && v.is_show() {
            self.draw_poster(r);
        }
        if has_bg {
            // Mockup Info frame's own scrim-l stops (stronger than Home's).
            r.gradient_h(
                full,
                &[
                    (0.0, b(1.0)),
                    (0.32, b(0.90)),
                    (0.62, b(0.45)),
                    (1.0, b(0.10)),
                ],
            );
        }
        r.gradient_v(
            Rect::new(0.0, CANVAS_H - 620.0, CANVAS_W, 620.0),
            &[
                (0.0, b(0.0)),
                (0.45, b(0.85)),
                (0.75, b(1.0)),
                (1.0, b(1.0)),
            ],
        );
        if poster && !v.is_show() {
            self.draw_poster(r);
        }
    }

    fn draw_poster(&self, r: &mut Renderer) {
        let rect = Rect::new(1304.0, 140.0, 520.0, 780.0);
        r.fill(rect, 14.0, c::CARD);
        let req = ImageReq::file(&self.view.poster, 520, 780, Fit::Cover { fx: 50, fy: 50 });
        r.image(&req, rect, 14.0, Color::WHITE);
    }

    fn draw_head(&self, r: &mut Renderer) {
        let v = &self.view;
        let x = MARGIN;
        // Clearlogo, bottom-left in a 700x190 box; the title only if there is none.
        let logo_box = Rect::new(x, 166.0, 700.0, 190.0);
        let logo = ImageReq::file(&v.logo, 700, 190, Fit::Contain);
        let drawn = !v.logo.is_empty()
            && r.image_in(&logo, logo_box, 0.0, 1.0, Color::WHITE)
                .is_some();
        if !drawn && (v.logo.is_empty() || r.image_failed(&logo)) {
            let st = style(Weight::Bold, 64.0, Color::WHITE);
            r.label(
                Rect::new(x, 276.0, 1000.0, 80.0),
                &v.title,
                &st,
                Align::Left,
            );
        }

        self.draw_meta(r, x, META_Y);

        if !v.plot.is_empty() {
            let st = style(Weight::Regular, 24.0, c::PLOT);
            r.paragraph(Rect::new(x, PLOT_Y, 900.0, 105.0), &v.plot, &st, 35.0, 3);
        }
    }

    /// Two-line meta row (skin `EmberMeta`, as on Home): text + ratings, then the source
    /// icon + file info. With no file info the source icon closes line 1.
    fn draw_meta(&self, r: &mut Renderer, left: f32, top: f32) {
        let v = &self.view;
        let line = |x: f32, y: f32| Rect::new(x, y, CANVAS_W - x - MARGIN, 34.0);
        let mut x = left;
        let meta = v.meta(self.clock_mins);
        if !meta.is_empty() {
            x += r.label(
                line(x, top),
                &meta,
                &style(Weight::Regular, 24.0, c::TEXT2),
                Align::Left,
            ) + 24.0;
        }
        let value = style(Weight::SemiBold, 24.0, Color::WHITE);
        let ratings = [
            (icon!("rt_imdb", 46, 24), 46.0, &v.ratings.imdb),
            (icon!("rt_tomato", 24, 24), 24.0, &v.ratings.rt),
            (icon!("rt_popcorn", 24, 24), 24.0, &v.ratings.aud),
        ];
        for (req, w, text) in ratings {
            if text.is_empty() {
                continue;
            }
            r.image_in(&req, Rect::new(x, top + 5.0, w, 24.0), 0.0, 0.5, c::ICON);
            x += w + 6.0;
            x += r.label(line(x, top), text, &value, Align::Left) + 16.0;
        }
        let src = match v.item.source {
            Source::Trex => icon!("src_trex", 22, 22),
            _ => icon!("src_jf", 22, 22),
        };
        if v.fileinfo.is_empty() {
            r.image_in(&src, Rect::new(x, top + 6.0, 22.0, 22.0), 0.0, 0.5, c::SRC);
        } else {
            let y = top + 42.0;
            r.image_in(&src, Rect::new(left, y + 6.0, 22.0, 22.0), 0.0, 0.5, c::SRC);
            let st = style(Weight::Regular, 24.0, c::DIM);
            r.label(line(left + 36.0, y), &v.fileinfo, &st, Align::Left);
        }
    }

    fn draw_buttons(&self, r: &mut Renderer) {
        let mut x = MARGIN;
        for b in self.buttons() {
            let focused = self.focus == Focus::Button(b);
            let label = self.btn_label(b);
            x += action_button(r, x, BTN_Y, &label, b == Btn::Play, focused) + BTN_GAP;
        }
    }

    fn draw_seasons(&self, r: &mut Renderer, now: Instant) {
        let v = &self.view;
        let focused_row = matches!(self.focus, Focus::Season(_));
        let first = self.first_season();
        for (i, s) in v
            .seasons
            .iter()
            .enumerate()
            .skip(first)
            .take(SEASONS_VISIBLE)
        {
            let x = MARGIN + (i - first) as f32 * SEASON_STEP;
            let rect = Rect::new(x, SEASON_Y, SEASON_W, 48.0);
            let selected = i == self.season;
            let (bg, st) = if selected && focused_row {
                (c::PILL_ON, style(Weight::SemiBold, 22.0, c::INK))
            } else if selected {
                (c::NAV_ON, style(Weight::SemiBold, 22.0, Color::WHITE))
            } else {
                (c::PILL, style(Weight::Medium, 22.0, c::MUTED))
            };
            let amount = focus_amount(&self.focus, &self.prev, &Focus::Season(i), &self.anim, now);
            let rect = rect.scaled(1.0 + widgets::FOCUS_SCALE * amount);
            r.fill(rect, rect.h / 2.0, bg);
            r.label(rect, &s.label, &st, Align::Center);
            if selected && focused_row {
                focus_ring(r, rect, rect.h / 2.0);
            }
        }
        // "10 episodes · 6 watched", right after the last pill.
        if let Some(s) = v.seasons.get(self.season) {
            let n = s.episodes.len();
            if n > 0 {
                let w = s.episodes.iter().filter(|e| e.watched).count();
                let mut text = format!("{n} episode{}", if n == 1 { "" } else { "s" });
                if w > 0 {
                    text.push_str(&format!(" · {w} watched"));
                }
                let k = v.seasons.len().min(SEASONS_VISIBLE) as f32;
                let x = MARGIN + k * SEASON_STEP + 12.0;
                let st = style(Weight::Regular, 20.0, c::DIM);
                r.label(Rect::new(x, SEASON_Y, 600.0, 48.0), &text, &st, Align::Left);
            }
        }
    }

    fn draw_episodes(&self, r: &mut Renderer, now: Instant) {
        let eps = self.episodes();
        let scroll = self.scroll.get(now);
        let first = scroll.floor() as usize;
        let row_focused = matches!(self.focus, Focus::Episode(_));
        for (i, e) in eps.iter().enumerate().skip(first).take(EP_VISIBLE + 1) {
            let x = MARGIN + (i as f32 - scroll) * EP_STEP;
            if x > CANVAS_W || x + LAND_W < 0.0 {
                continue;
            }
            let base = Rect::new(x, EP_Y, LAND_W, LAND_H);
            let focused = row_focused && i == self.episode;
            let amount = focus_amount(&self.focus, &self.prev, &Focus::Episode(i), &self.anim, now);
            widgets::landscape_card(r, base, &e.thumb, e.progress, amount, focused);
            if e.watched && e.progress <= 0.0 {
                // Watched: a full grey bar where the progress bar would be.
                let s = 1.0 + widgets::FOCUS_SCALE * amount;
                let rect = base.scaled(s);
                let bar = Rect::new(rect.x, rect.bottom() - 6.0 * s, rect.w, 6.0 * s);
                r.fill_clipped(bar, rect, 12.0 * s, c::WATCHED);
            }
            let ly = base.bottom() + 12.0;
            let sub = if e.resume_secs > 0 && e.duration_secs > e.resume_secs {
                format!("{} left", fmt_duration(e.duration_secs - e.resume_secs))
            } else if e.duration_secs > 0 {
                fmt_duration(e.duration_secs)
            } else {
                String::new()
            };
            let sub_st = style(Weight::Regular, 20.0, c::DIM);
            let sub_w = if sub.is_empty() {
                0.0
            } else {
                r.measure(&sub, &sub_st).ceil() + 12.0
            };
            if !sub.is_empty() {
                r.label(Rect::new(x, ly, LAND_W, 28.0), &sub, &sub_st, Align::Right);
            }
            let st = if focused {
                style(Weight::SemiBold, 20.0, Color::WHITE)
            } else {
                style(Weight::Regular, 20.0, c::MUTED)
            };
            let title = format!("{} · {}", e.episode, e.title);
            r.label(
                Rect::new(x, ly, LAND_W - sub_w, 28.0),
                &title,
                &st,
                Align::Left,
            );
        }
    }

    fn draw_cast(&self, r: &mut Renderer) {
        let v = &self.view;
        if !v.crew.is_empty() {
            let st = style(Weight::Regular, 20.0, c::MUTED);
            r.label(
                Rect::new(MARGIN, CAST_Y, 1180.0, 30.0),
                &v.crew,
                &st,
                Align::Left,
            );
        }
        // 9 whole slots from x 92; 6 while the no-backdrop poster takes the right side.
        let max = if v.backdrop.is_empty() && !v.poster.is_empty() {
            6
        } else {
            9
        };
        let top = CAST_Y + 52.0;
        for (i, p) in v.cast.iter().take(max).enumerate() {
            let x = MARGIN - 4.0 + i as f32 * CAST_STEP;
            let disc = Rect::new(x + 4.0, top, CAST_DISC, CAST_DISC);
            // Faint rim so a dark photo edge does not melt into the page.
            r.fill(disc.inflate(2.0), CAST_DISC / 2.0 + 2.0, c::PILL);
            r.fill(disc, CAST_DISC / 2.0, c::CARD);
            if !p.image.is_empty() {
                let req = ImageReq::file(&p.image, 168, 168, Fit::Cover { fx: 50, fy: 20 });
                r.image(&req, disc, CAST_DISC / 2.0, Color::WHITE);
            }
            let name = style(Weight::Regular, 20.0, Color::WHITE);
            r.label(
                Rect::new(x, top + 180.0, 176.0, 28.0),
                &p.name,
                &name,
                Align::Center,
            );
            let role = style(Weight::Regular, 18.0, c::DIM);
            r.label(
                Rect::new(x, top + 208.0, 176.0, 26.0),
                &p.role,
                &role,
                Align::Center,
            );
        }
    }
}

/// An Info action button (skin `EmberInfoButton`): 66 high, radius 12, 32 px padding,
/// e_btn when idle, solid white with dark ink when focused. Returns its width.
fn action_button(
    r: &mut Renderer,
    x: f32,
    y: f32,
    label: &str,
    play_icon: bool,
    focused: bool,
) -> f32 {
    // One weight in both states, so the row never shifts as focus moves (skin: e24m).
    let st = style(Weight::Medium, 24.0, if focused { c::INK } else { c::TEXT });
    let icon_w = if play_icon { 22.0 + 14.0 } else { 0.0 };
    let w = r.measure(label, &st).ceil() + 64.0 + icon_w;
    let rect = Rect::new(x, y, w, BTN_H);
    r.fill(rect, 12.0, if focused { Color::WHITE } else { c::BTN });
    if play_icon {
        let tint = if focused { c::INK } else { c::TEXT };
        r.image_in(
            &icon!("play", 22, 22),
            Rect::new(x + 32.0, y, 22.0, BTN_H),
            0.0,
            0.5,
            tint,
        );
    }
    r.label(
        Rect::new(x + 32.0 + icon_w, y, w - 64.0 - icon_w, BTN_H),
        label,
        &st,
        Align::Left,
    );
    w
}

impl Screen for InfoScreen {
    fn key(&mut self, key: Key, now: Instant) -> Outcome {
        if key == Key::Back {
            return Outcome::Back;
        }
        match self.focus {
            Focus::Button(b) => self.key_button(b, key, now),
            Focus::Season(_) => self.key_season(key, now),
            Focus::Episode(i) => self.key_episode(i, key, now),
        }
    }

    fn animating(&self, now: Instant) -> bool {
        self.anim.active(now) || self.scroll.active(now) || self.swap.active(now)
    }

    fn draw(&self, r: &mut Renderer, now: Instant) {
        r.fill(Rect::new(0.0, 0.0, CANVAS_W, CANVAS_H), 0.0, c::BASE);
        self.draw_backdrop(r);
        self.draw_head(r);
        self.draw_buttons(r);

        if !self.view.is_show() {
            if !self.view.cast.is_empty() {
                self.draw_cast(r);
            }
            return;
        }
        let swap = self.swap.get(now);
        if swap < 1.0 {
            r.set_opacity(1.0 - swap);
            self.draw_seasons(r, now);
            self.draw_episodes(r, now);
        }
        if swap > 0.0 {
            r.set_opacity(swap);
            self.draw_cast(r);
        }
        r.set_opacity(1.0);
    }
}

// ---- samples ---------------------------------------------------------------------------

fn person(art: &str, name: &str, role: &str, img: &str) -> Person {
    Person {
        name: name.into(),
        role: role.into(),
        image: if img.is_empty() {
            String::new()
        } else {
            format!("{art}/{img}")
        },
    }
}

/// Saltburn (Jellyfin, with file info and a resume point). The mockup has no headshots,
/// so a few poster images stand in to exercise the circular crop; one is left empty.
pub fn sample_movie_view(art: &str) -> InfoView {
    InfoView {
        item: ItemRef { source: Source::Jellyfin, kind: Kind::Movie, id: "saltburn".into() },
        title: "Saltburn".into(),
        year: Some(2023),
        runtime_mins: 131,
        genres: "Drama, Thriller".into(),
        ratings: Ratings { imdb: "7.0".into(), rt: "71%".into(), aud: "78%".into() },
        fileinfo: "4K HDR · Dolby Atmos 5.1".into(),
        plot: "Struggling to find his place at Oxford, Oliver Quick is drawn into the world of the charming, aristocratic Felix Catton, who invites him to Saltburn, his eccentric family's sprawling estate, for a summer never to be forgotten.".into(),
        backdrop: format!("{art}/sp_saltburn_bg.jpg"),
        logo: format!("{art}/sp_saltburn_logo.png"),
        poster: format!("{art}/jf0.jpg"),
        watched: false,
        resume_secs: 0,
        in_my_list: false,
        next_up: None,
        seasons: Vec::new(),
        crew: "Directed by Emerald Fennell".into(),
        cast: vec![
            person(art, "Barry Keoghan", "Oliver Quick", "jf1.jpg"),
            person(art, "Jacob Elordi", "Felix Catton", "jf2.jpg"),
            person(art, "Rosamund Pike", "Elspeth Catton", "jf3.jpg"),
            person(art, "Richard E. Grant", "Sir James Catton", "jf4.jpg"),
            person(art, "Alison Oliver", "Venetia Catton", "jf5.jpg"),
            person(art, "Archie Madekwe", "Farleigh Start", "jf6.jpg"),
            person(art, "Carey Mulligan", "Poor Dear Pamela", ""),
            person(art, "Paul Rhys", "Duncan", "jf7.jpg"),
            person(art, "Ewan Mitchell", "Michael Gavey", "jf8.jpg"),
        ],
    }
}

/// Widow's Bay (Jellyfin show, no file info), as in the mockup: Season 1, episodes 1-6
/// watched, Resume S1 · E7.
pub fn sample_show_view(art: &str) -> InfoView {
    let titles = [
        "Welcome to Widow's Bay",
        "The Lighthouse",
        "Town Meeting",
        "Low Tide",
        "What to Expect on Your Trip",
        "Our History",
        "Seasickness",
        "Your Baggage",
        "Emergency Shelter",
        "Departures",
    ];
    let thumbs = [
        "ep3.jpg", "ep4.jpg", "ep2.jpg", "ep1.jpg", "ep0.jpg", "ep1.jpg", "ep2.jpg", "ep3.jpg",
        "ep4.jpg", "ep0.jpg",
    ];
    let episodes: Vec<EpisodeView> = titles
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let n = i as i32 + 1;
            let (resume, progress) = if n == 7 {
                (31 * 60 * 2 / 3, 0.4)
            } else {
                (0, 0.0)
            };
            EpisodeView {
                item: ItemRef {
                    source: Source::Jellyfin,
                    kind: Kind::Episode,
                    id: format!("wb-s1e{n}"),
                },
                season: 1,
                episode: n,
                title: (*t).into(),
                thumb: format!("{art}/{}", thumbs[i]),
                duration_secs: if n == 7 { 31 * 60 + resume } else { 52 * 60 },
                watched: n <= 6,
                resume_secs: resume,
                progress,
            }
        })
        .collect();
    let next = &episodes[6];
    InfoView {
        item: ItemRef { source: Source::Jellyfin, kind: Kind::Show, id: "widows-bay".into() },
        title: "Widow's Bay".into(),
        year: Some(2026),
        runtime_mins: 0,
        genres: "Drama, Comedy, Mystery".into(),
        ratings: Ratings { imdb: "7.9".into(), rt: "94%".into(), aud: "88%".into() },
        fileinfo: String::new(),
        plot: "The mayor of a New England town resolves to turn it into the next tourist hot spot, despite local warnings that it's cursed.".into(),
        backdrop: format!("{art}/show_bg.jpg"),
        logo: format!("{art}/show_logo.png"),
        poster: format!("{art}/jf9.jpg"),
        watched: false,
        resume_secs: 0,
        in_my_list: true,
        next_up: Some(NextUp {
            item: next.item.clone(),
            season: 1,
            episode: 7,
            resume_secs: next.resume_secs,
        }),
        seasons: vec![SeasonView { number: 1, label: "Season 1".into(), episodes }],
        crew: "Created by Katie Dippold".into(),
        cast: vec![
            person(art, "Matthew Rhys", "Mayor Tom Loftis", "tx1.jpg"),
            person(art, "Stephen Root", "Wyck", "tx2.jpg"),
            person(art, "Kate O'Flynn", "Patricia", "tx3.jpg"),
            person(art, "Kingston Rumi", "Evan Loftis", ""),
            person(art, "Dale Dickey", "Arla", "tx4.jpg"),
            person(art, "Kevin Carroll", "Leeds", "tx5.jpg"),
        ],
    }
}

pub fn sample_movie(art_dir: &str) -> Box<dyn Screen> {
    let mut s = InfoScreen::new(sample_movie_view(art_dir), Instant::now());
    s.set_clock(20, 30);
    Box::new(s)
}

pub fn sample_show(art_dir: &str) -> Box<dyn Screen> {
    let mut s = InfoScreen::new(sample_show_view(art_dir), Instant::now());
    s.set_clock(20, 30);
    Box::new(s)
}

// ---- tests -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn press(s: &mut InfoScreen, keys: &[Key]) -> Outcome {
        let now = Instant::now();
        let mut last = Outcome::Ignored;
        for k in keys {
            last = s.key(*k, now);
        }
        last
    }

    fn show() -> InfoScreen {
        InfoScreen::new(sample_show_view("/art"), Instant::now())
    }

    fn movie() -> InfoScreen {
        InfoScreen::new(sample_movie_view("/art"), Instant::now())
    }

    #[test]
    fn show_opens_on_resume_episode() {
        let s = show();
        assert_eq!(s.focus(), Focus::Button(Btn::Play));
        assert_eq!(
            s.buttons(),
            vec![Btn::Play, Btn::Mark, Btn::Cast, Btn::MyList]
        );
        assert_eq!(s.btn_label(Btn::Play), "Resume S1 · E7");
        assert_eq!(s.episode, 6);
        assert_eq!(
            s.scroll_target(),
            4.0,
            "episodes 5-9 in view, as in the mockup"
        );
    }

    #[test]
    fn show_play_resumes_next_up() {
        let mut s = show();
        match press(&mut s, &[Key::Ok]) {
            Outcome::Play(p) => {
                assert_eq!(p.item.id, "wb-s1e7");
                assert_eq!(p.resume, Some(1240.0));
            }
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn show_down_up_path() {
        let mut s = show();
        press(&mut s, &[Key::Right, Key::Down]);
        assert_eq!(s.focus(), Focus::Season(0));
        press(&mut s, &[Key::Down]);
        assert_eq!(s.focus(), Focus::Episode(6));
        press(&mut s, &[Key::Right, Key::Right, Key::Right, Key::Right]);
        assert_eq!(s.focus(), Focus::Episode(9), "clamps at the last episode");
        assert_eq!(press(&mut s, &[Key::Right]), Outcome::Consumed);
        assert_eq!(s.scroll_target(), 5.0);
        // OK plays the focused episode from the start (not watched, no resume).
        match press(&mut s, &[Key::Ok]) {
            Outcome::Play(p) => assert_eq!((p.item.id.as_str(), p.resume), ("wb-s1e10", None)),
            o => panic!("{o:?}"),
        }
        press(&mut s, &[Key::Up, Key::Up]);
        assert_eq!(
            s.focus(),
            Focus::Button(Btn::Mark),
            "back to the last-used button"
        );
        assert_eq!(press(&mut s, &[Key::Up]), Outcome::Consumed);
    }

    #[test]
    fn cast_swaps_and_down_stays() {
        let mut s = show();
        press(&mut s, &[Key::Right, Key::Right]);
        assert_eq!(s.focus(), Focus::Button(Btn::Cast));
        assert_eq!(s.swap.target(), 1.0);
        assert_eq!(press(&mut s, &[Key::Down]), Outcome::Consumed);
        assert_eq!(s.focus(), Focus::Button(Btn::Cast));
        press(&mut s, &[Key::Left]);
        assert_eq!(s.swap.target(), 0.0);
        press(&mut s, &[Key::Right, Key::Right]);
        assert_eq!(s.focus(), Focus::Button(Btn::MyList));
        assert_eq!(s.swap.target(), 0.0);
    }

    #[test]
    fn my_list_and_watched_flip_optimistically() {
        let mut s = show();
        let o = press(&mut s, &[Key::Right, Key::Right, Key::Right, Key::Ok]);
        assert_eq!(
            o,
            Outcome::Command(Command::SetMyList {
                item: s.view.item.clone(),
                on: false
            })
        );
        assert_eq!(s.btn_label(Btn::MyList), "Add to My List");
        let o = press(&mut s, &[Key::Left, Key::Left, Key::Ok]);
        assert_eq!(
            o,
            Outcome::Command(Command::SetWatched {
                item: s.view.item.clone(),
                watched: true
            })
        );
        assert_eq!(s.btn_label(Btn::Mark), "Mark unwatched");
        assert!(s.view.seasons[0]
            .episodes
            .iter()
            .all(|e| e.watched && e.progress == 0.0));
        assert_eq!(s.btn_label(Btn::Play), "Play S1 · E7");
    }

    #[test]
    fn movie_buttons_and_ends() {
        let mut s = movie();
        assert_eq!(
            s.buttons(),
            vec![Btn::Play, Btn::Mark, Btn::MyList],
            "no Cast button on movies"
        );
        assert_eq!(s.view.meta(None), "2023 · 2h 11m · Drama, Thriller");
        assert!(s.set_clock(20, 30));
        assert_eq!(
            s.view.meta(s.clock_mins),
            "2023 · 2h 11m · Drama, Thriller · Ends 22:41"
        );
        s.view.resume_secs = 3600;
        assert_eq!(s.btn_label(Btn::Play), "Resume");
        assert_eq!(
            s.view.ends(Some(23 * 60 + 30)).as_deref(),
            Some("Ends 00:41")
        );
        // Down does nothing on a movie (cast row is not focusable).
        assert_eq!(press(&mut s, &[Key::Down]), Outcome::Consumed);
        assert_eq!(s.focus(), Focus::Button(Btn::Play));
        match press(&mut s, &[Key::Ok]) {
            Outcome::Play(p) => {
                assert_eq!((p.item.id.as_str(), p.resume), ("saltburn", Some(3600.0)))
            }
            o => panic!("{o:?}"),
        }
        // Marking watched clears the resume point.
        press(&mut s, &[Key::Right, Key::Ok]);
        assert_eq!(s.btn_label(Btn::Play), "Play");
        assert_eq!(press(&mut s, &[Key::Back]), Outcome::Back);
    }

    #[test]
    fn many_seasons_scroll_and_global_keys_pass_through() {
        let mut v = sample_show_view("/art");
        for n in 2..=12 {
            v.seasons.push(SeasonView {
                number: n,
                label: format!("Season {n}"),
                episodes: Vec::new(),
            });
        }
        let mut s = InfoScreen::new(v, Instant::now());
        press(&mut s, &[Key::Down]);
        for _ in 0..11 {
            press(&mut s, &[Key::Right]);
            let first = s.first_season();
            assert!(s.season >= first && s.season < first + SEASONS_VISIBLE);
        }
        assert_eq!(s.focus(), Focus::Season(11));
        assert_eq!(s.first_season(), 5);
        assert_eq!(press(&mut s, &[Key::Right]), Outcome::Consumed);
        for k in [Key::Home, Key::Menu, Key::Info, Key::Stop] {
            assert_eq!(press(&mut s, &[k]), Outcome::Ignored, "{k:?}");
        }
    }

    #[test]
    fn hidden_buttons() {
        let mut v = sample_show_view("/art");
        v.next_up = None;
        v.cast.clear();
        let mut s = InfoScreen::new(v, Instant::now());
        assert_eq!(s.buttons(), vec![Btn::Mark, Btn::MyList]);
        assert_eq!(s.focus(), Focus::Button(Btn::Mark));
        press(&mut s, &[Key::Down]);
        assert_eq!(s.focus(), Focus::Season(0));
    }

    #[test]
    fn season_change_resets_episode_and_late_episodes() {
        let mut v = sample_show_view("/art");
        v.seasons.push(SeasonView {
            number: 2,
            label: "Season 2".into(),
            episodes: Vec::new(),
        });
        let mut s = InfoScreen::new(v, Instant::now());
        assert!(s.view.meta(None).contains("2 seasons"));
        press(&mut s, &[Key::Down, Key::Right]);
        assert_eq!(s.focus(), Focus::Season(1));
        assert_eq!(
            press(&mut s, &[Key::Down]),
            Outcome::Consumed,
            "no episodes yet"
        );
        let mut eps = s.view.seasons[0].episodes.clone();
        eps.truncate(3);
        s.set_episodes(2, eps, Instant::now());
        press(&mut s, &[Key::Down]);
        assert_eq!(s.focus(), Focus::Episode(0));
        press(&mut s, &[Key::Up, Key::Left, Key::Down]);
        assert_eq!(
            s.focus(),
            Focus::Episode(0),
            "a different season starts at episode 1"
        );
    }

    #[test]
    fn set_view_keeps_focus_deep_in_a_season() {
        let mut s = show();
        press(&mut s, &[Key::Right, Key::Down, Key::Down, Key::Right, Key::Right]);
        assert_eq!(s.focus(), Focus::Episode(8));
        let scroll = s.scroll_target();
        // A late refresh (art, ratings, cast) of the same item: nothing moves.
        let mut fresh = sample_show_view("/art");
        fresh.plot = "Updated plot".into();
        s.set_view(fresh, Instant::now());
        assert_eq!(s.focus(), Focus::Episode(8));
        assert_eq!(s.scroll_target(), scroll);
        assert_eq!(s.view().plot, "Updated plot");
        // The season shrank under the focused episode: focus clamps to the last one.
        let mut fewer = sample_show_view("/art");
        fewer.seasons[0].episodes.truncate(4);
        s.set_view(fewer, Instant::now());
        assert_eq!(s.focus(), Focus::Episode(3));
        // No seasons any more: back to the first button.
        let mut none = sample_show_view("/art");
        none.seasons.clear();
        s.set_view(none, Instant::now());
        assert!(matches!(s.focus(), Focus::Button(_)));
    }
}
