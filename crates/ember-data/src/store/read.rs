//! UI queries. Everything here is a local read: no network, bounded work, plain structs out.

use super::{now, Result, Store, DETAILS_TTL};
use crate::clients::bazarr::BazarrTarget;
use crate::model::*;
use crate::people;
use crate::text::{fileinfo_probe, fmt_runtime, genres_str, meta_line, tmdb_size, wall_poster};
use rusqlite::{params, OptionalExtension, Row as SqlRow};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Cards in a home row (whole rows of 8 on a 1080p canvas).
pub const ROW_MAX: usize = 16;
/// Continue Watching length.
pub const CONTINUE_MAX: usize = 20;
/// History entries count as finished from this fraction on.
pub const DONE: f64 = 0.92;

fn frac(pos: i64, total: i64) -> f32 {
    if total > 0 && pos > 0 {
        (pos as f64 / total as f64).clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

fn se(season: i32, episode: i32) -> String {
    format!("S{season} · E{episode}")
}

fn left(pos: i64, total: i64) -> String {
    if total <= 0 {
        return String::new();
    }
    let mins = ((total - pos).max(0) + 59) / 60;
    let r = fmt_runtime(mins);
    if r.is_empty() {
        r
    } else {
        format!("{r} left")
    }
}

fn str_of(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn first_url(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .find_map(|x| x.as_str().map(str::to_string))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn split_genres(s: &str) -> Vec<String> {
    s.split(['/', ',', '&'])
        .map(|g| g.trim().to_string())
        .filter(|g| !g.is_empty())
        .collect()
}

/// Extracted MDBList data (see [`crate::clients::mdblist::extract`]).
struct Mdb {
    ratings: Ratings,
    runtime: i64,
    genres: Vec<String>,
    plot: String,
    backdrop: String,
    poster: String,
}

struct JfItem {
    id: String,
    kind: String,
    title: String,
    year: Option<i32>,
    imdb: Option<String>,
    tmdb: Option<String>,
    overview: String,
    genres: String,
    runtime_secs: i64,
    season_count: i64,
    poster: String,
    backdrop: String,
    logo: String,
    fileinfo: String,
    people: String,
}

// Jellyfin's own played/resume columns are not read: watch state is per profile, from
// `watch_history`.
const JF_COLS: &str = "id, kind, title, year, imdb, tmdb, overview, genres, runtime_secs, \
                       season_count, poster, backdrop, logo, fileinfo, people";

fn jf_item(r: &SqlRow) -> rusqlite::Result<JfItem> {
    Ok(JfItem {
        id: r.get(0)?,
        kind: r.get(1)?,
        title: r.get(2)?,
        year: r.get(3)?,
        imdb: r.get(4)?,
        tmdb: r.get(5)?,
        overview: r.get(6)?,
        genres: r.get(7)?,
        runtime_secs: r.get(8)?,
        season_count: r.get(9)?,
        poster: r.get(10)?,
        backdrop: r.get(11)?,
        logo: r.get(12)?,
        fileinfo: r.get(13)?,
        people: r.get(14)?,
    })
}

/// A Jellyfin episode. `played`, `position_secs` and `last_played` are the profile's state
/// from `watch_history` (see `Store::jf_overlay`), not Jellyfin's.
#[derive(Clone)]
struct JfEp {
    id: String,
    series_id: String,
    series_name: String,
    season: i32,
    episode: i32,
    title: String,
    overview: String,
    runtime_secs: i64,
    played: bool,
    position_secs: i64,
    last_played: i64,
    thumb: String,
    fileinfo: String,
}

const JF_EP_COLS: &str =
    "id, series_id, series_name, season, episode, title, overview, runtime_secs, thumb, fileinfo";

fn jf_ep(r: &SqlRow) -> rusqlite::Result<JfEp> {
    Ok(JfEp {
        id: r.get(0)?,
        series_id: r.get(1)?,
        series_name: r.get(2)?,
        season: r.get(3)?,
        episode: r.get(4)?,
        title: r.get(5)?,
        overview: r.get(6)?,
        runtime_secs: r.get(7)?,
        played: false,
        position_secs: 0,
        last_played: 0,
        thumb: r.get(8)?,
        fileinfo: r.get(9)?,
    })
}

/// Ember's next-episode rule (`_pick_next`): the resume point, else the first unwatched after
/// the most recently played watched episode, else the first unwatched. Specials are skipped.
fn pick_next(eps: &[JfEp]) -> Option<&JfEp> {
    let mut eps: Vec<&JfEp> = eps.iter().filter(|e| e.season > 0).collect();
    eps.sort_by_key(|e| (e.season, e.episode));
    if let Some(e) = eps
        .iter()
        .filter(|e| e.position_secs > 0 && !e.played)
        .max_by_key(|e| e.last_played)
    {
        return Some(e);
    }
    let last = eps
        .iter()
        .enumerate()
        .filter(|(_, e)| e.played)
        .max_by_key(|(i, e)| (e.last_played, *i))
        .map(|(i, _)| i);
    if let Some(i) = last {
        if let Some(e) = eps[i + 1..].iter().find(|e| !e.played) {
            return Some(e);
        }
    }
    eps.into_iter().find(|e| !e.played)
}

struct TrexMovie {
    title: String,
    year: Option<i32>,
    tmdb: Option<String>,
    icon: String,
    ext: String,
}

struct TrexShow {
    series_id: i64,
    title: String,
    year: Option<i32>,
    tmdb: Option<String>,
    genre: String,
    plot: String,
    cover: String,
    backdrop: String,
}

#[derive(Clone)]
struct TrexEp {
    id: String,
    series_id: i64,
    season: i32,
    episode: i32,
    title: String,
    plot: String,
    thumb: String,
    duration_secs: i64,
    ext: String,
    fileinfo: String,
}

const TREX_EP_COLS: &str =
    "id, series_id, season, episode, title, plot, thumb, duration_secs, ext, fileinfo";

fn trex_ep(r: &SqlRow) -> rusqlite::Result<TrexEp> {
    Ok(TrexEp {
        id: r.get(0)?,
        series_id: r.get(1)?,
        season: r.get(2)?,
        episode: r.get(3)?,
        title: r.get(4)?,
        plot: r.get(5)?,
        thumb: r.get(6)?,
        duration_secs: r.get(7)?,
        ext: r.get(8)?,
        fileinfo: r.get(9)?,
    })
}

/// A watch-history record of one profile.
#[derive(Clone)]
pub(crate) struct Hist {
    pub source: String,
    pub kind: String,
    pub id: String,
    pub series_id: String,
    pub season: i32,
    pub episode: i32,
    pub pos: i64,
    pub total: i64,
    pub finished: bool,
    pub updated: i64,
}

fn hist(r: &SqlRow) -> rusqlite::Result<Hist> {
    Ok(Hist {
        source: r.get(0)?,
        kind: r.get(1)?,
        id: r.get(2)?,
        series_id: r.get(3)?,
        season: r.get(4)?,
        episode: r.get(5)?,
        pos: r.get(6)?,
        total: r.get(7)?,
        finished: r.get(8)?,
        updated: r.get(9)?,
    })
}

const HIST_COLS: &str =
    "source, kind, id, series_id, season, episode, pos, total, finished, updated";

/// Records' duration, else the catalogue's.
fn total_or(h: i64, catalogue: i64) -> i64 {
    if h > 0 {
        h
    } else {
        catalogue
    }
}

/// Every regular episode (season > 0) watched, and there is at least one.
fn all_watched(eps: &[JfEp]) -> bool {
    let mut regular = eps.iter().filter(|e| e.season > 0).peekable();
    regular.peek().is_some() && regular.all(|e| e.played)
}

impl Store {
    // ------------------------------------------------------------------ lookups

    fn jf(&self, id: &str) -> Result<Option<JfItem>> {
        self.conn
            .prepare_cached(&format!("SELECT {JF_COLS} FROM jellyfin_items WHERE id=?"))?
            .query_row([id], jf_item)
            .optional()
    }

    /// A show's episodes in order, with `profile`'s watch state.
    fn jf_eps(&self, profile: ProfileId, series_id: &str) -> Result<Vec<JfEp>> {
        let mut st = self.conn.prepare_cached(&format!(
            "SELECT {JF_EP_COLS} FROM jellyfin_episodes WHERE series_id=? ORDER BY season, episode"
        ))?;
        let mut eps = st
            .query_map([series_id], jf_ep)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        self.jf_overlay(profile, &mut eps)?;
        Ok(eps)
    }

    /// One episode (catalogue data only; see [`Store::jf_overlay`] for watch state).
    fn jf_episode(&self, id: &str) -> Result<Option<JfEp>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {JF_EP_COLS} FROM jellyfin_episodes WHERE id=?"
            ))?
            .query_row([id], jf_ep)
            .optional()
    }

    /// One episode with `profile`'s watch state.
    fn jf_episode_for(&self, profile: ProfileId, id: &str) -> Result<Option<JfEp>> {
        let Some(e) = self.jf_episode(id)? else {
            return Ok(None);
        };
        let mut eps = [e];
        self.jf_overlay(profile, &mut eps)?;
        let [e] = eps;
        Ok(Some(e))
    }

    /// Fills the episodes' watch state from `profile`'s history (one row per episode).
    fn jf_overlay(&self, profile: ProfileId, eps: &mut [JfEp]) -> Result<()> {
        for e in eps.iter_mut() {
            if let Some(h) = self.history(profile, Source::Jellyfin, "episode", &e.id)? {
                e.played = h.finished;
                e.position_secs = if h.finished { 0 } else { h.pos };
                e.last_played = h.updated;
            }
        }
        Ok(())
    }

    /// Whether `profile` has watched every regular episode of a Jellyfin show.
    fn jf_show_watched(&self, profile: ProfileId, series_id: &str) -> Result<bool> {
        let (n, done): (i64, i64) = self
            .conn
            .prepare_cached(
                "SELECT COUNT(*), COALESCE(SUM(w.finished = 1), 0) FROM jellyfin_episodes e
                 LEFT JOIN watch_history w ON w.profile = ?1 AND w.source = 'jf' AND w.kind = 'episode' AND w.id = e.id
                 WHERE e.series_id = ?2 AND e.season > 0",
            )?
            .query_row(params![profile.0, series_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(n > 0 && n == done)
    }

    fn trex_movie(&self, id: &str) -> Result<Option<TrexMovie>> {
        let Ok(id) = id.parse::<i64>() else {
            return Ok(None);
        };
        self.conn
            .prepare_cached(
                &self
                    .g("SELECT title, year, tmdb, icon, ext FROM trex_movies WHERE stream_id=?")?,
            )?
            .query_row([id], |r| {
                Ok(TrexMovie {
                    title: r.get(0)?,
                    year: r.get(1)?,
                    tmdb: r.get(2)?,
                    icon: r.get(3)?,
                    ext: r.get(4)?,
                })
            })
            .optional()
    }

    fn trex_show(&self, id: &str) -> Result<Option<TrexShow>> {
        let Ok(id) = id.parse::<i64>() else {
            return Ok(None);
        };
        self.conn
            .prepare_cached(&self.g(
                "SELECT series_id, title, year, tmdb, genre, plot, cover, backdrop FROM trex_series WHERE series_id=?",
            )?)?
            .query_row([id], |r| {
                Ok(TrexShow {
                    series_id: r.get(0)?,
                    title: r.get(1)?,
                    year: r.get(2)?,
                    tmdb: r.get(3)?,
                    genre: r.get(4)?,
                    plot: r.get(5)?,
                    cover: r.get(6)?,
                    backdrop: r.get(7)?,
                })
            })
            .optional()
    }

    fn trex_eps(&self, series_id: i64) -> Result<Vec<TrexEp>> {
        let mut st = self.conn.prepare_cached(&format!(
            "SELECT {TREX_EP_COLS} FROM trex_episodes WHERE series_id=? ORDER BY season, episode"
        ))?;
        let rows = st.query_map([series_id], trex_ep)?;
        rows.collect()
    }

    fn trex_episode(&self, id: &str) -> Result<Option<TrexEp>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {TREX_EP_COLS} FROM trex_episodes WHERE id=?"
            ))?
            .query_row([id], trex_ep)
            .optional()
    }

    pub(crate) fn history(
        &self,
        profile: ProfileId,
        source: Source,
        kind: &str,
        id: &str,
    ) -> Result<Option<Hist>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {HIST_COLS} FROM watch_history WHERE profile=? AND source=? AND kind=? AND id=?"
            ))?
            .query_row(params![profile.0, source.as_str(), kind, id], hist)
            .optional()
    }

    /// `profile`'s history, newest first (ties: latest episode first).
    pub(crate) fn all_history(&self, profile: ProfileId) -> Result<Vec<Hist>> {
        let mut st = self.conn.prepare_cached(&format!(
            "SELECT {HIST_COLS} FROM watch_history WHERE profile=?
             ORDER BY updated DESC, season DESC, episode DESC"
        ))?;
        let rows = st.query_map([profile.0], hist)?;
        rows.collect()
    }

    /// Trex shows with an episode in any profile's history (sync keeps their episode lists).
    pub(crate) fn trex_history_series(&self) -> Result<Vec<String>> {
        let mut st = self.conn.prepare_cached(
            "SELECT DISTINCT series_id FROM watch_history
             WHERE source='trex' AND kind='episode' AND series_id != ''",
        )?;
        let rows = st.query_map([], |r| r.get(0))?;
        rows.collect()
    }

    /// The show's most recent episode record (for Trex, the only one).
    fn show_history(
        &self,
        profile: ProfileId,
        source: Source,
        series_id: &str,
    ) -> Result<Option<Hist>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {HIST_COLS} FROM watch_history WHERE profile=? AND source=? AND kind='episode' AND series_id=?
                 ORDER BY updated DESC, season DESC, episode DESC LIMIT 1"
            ))?
            .query_row(params![profile.0, source.as_str(), series_id], hist)
            .optional()
    }

    /// MDBList data for an item's ids, if cached and successful. Also says whether a lookup is due.
    fn mdb(
        &self,
        kind: Kind,
        imdb: Option<&str>,
        tmdb: Option<&str>,
    ) -> Result<(Option<Mdb>, bool)> {
        let k = if kind == Kind::Movie { "movie" } else { "show" };
        let mut keys = Vec::new();
        if let Some(i) = imdb.filter(|i| i.starts_with("tt")) {
            keys.push(format!("{k}:imdb:{i}"));
        }
        if let Some(t) = tmdb.filter(|t| !t.is_empty() && *t != "0") {
            keys.push(format!("{k}:tmdb:{t}"));
        }
        if keys.is_empty() {
            return Ok((None, false));
        }
        let mut due = true;
        for key in &keys {
            if let Some((fetched, status, data)) = self.mdblist_get(key)? {
                if now() - fetched < DETAILS_TTL {
                    due = false;
                }
                if status == 200 {
                    if let Some(v) = data
                        .as_deref()
                        .and_then(|d| serde_json::from_str::<Value>(d).ok())
                    {
                        let genres = v
                            .get("genres")
                            .and_then(|g| g.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|x| x.as_str().map(str::to_string))
                                    .collect()
                            })
                            .unwrap_or_default();
                        return Ok((
                            Some(Mdb {
                                ratings: Ratings {
                                    imdb: str_of(&v, "imdb"),
                                    rt: str_of(&v, "rt"),
                                    aud: str_of(&v, "aud"),
                                },
                                runtime: v.get("runtime").and_then(|r| r.as_i64()).unwrap_or(0),
                                genres,
                                plot: str_of(&v, "plot"),
                                backdrop: str_of(&v, "backdrop"),
                                poster: str_of(&v, "poster"),
                            }),
                            due,
                        ));
                    }
                }
            }
        }
        Ok((None, due))
    }

    fn logo_for(&self, item: &ItemRef) -> Result<String> {
        Ok(self
            .trakt_get(&format!("logo:{item}"))?
            .map(|(_, u)| u)
            .unwrap_or_default())
    }

    // ------------------------------------------------------------------ cards

    /// A poster card for any item (home rows, My List), with `profile`'s watch state. `None`
    /// when the item is gone.
    pub fn card(&self, profile: ProfileId, item: &ItemRef) -> Result<Option<Card>> {
        let card = |title: String, year: Option<i32>, image: String, watched: bool| Card {
            item: item.clone(),
            title,
            sub: String::new(),
            year,
            image,
            progress: 0.0,
            watched,
            episode: None,
        };
        Ok(match (item.source, item.kind) {
            (Source::Jellyfin, Kind::Movie | Kind::Show) => match self.jf(&item.id)? {
                Some(j) if j.kind == "show" => {
                    let w = self.jf_show_watched(profile, &j.id)?;
                    Some(card(j.title, j.year, self.art(&j.poster), w))
                }
                Some(j) => {
                    let h = self.history(profile, Source::Jellyfin, "movie", &j.id)?;
                    let w = h.as_ref().is_some_and(|h| h.finished);
                    let mut c = card(j.title, j.year, self.art(&j.poster), w);
                    if let Some(h) = h.filter(|h| !h.finished) {
                        c.progress = frac(h.pos, total_or(h.total, j.runtime_secs));
                    }
                    Some(c)
                }
                None => None,
            },
            (Source::Trex, Kind::Movie) => self.trex_movie(&item.id)?.map(|m| {
                let h = self
                    .history(profile, Source::Trex, "movie", &item.id)
                    .ok()
                    .flatten();
                let mut c = card(
                    m.title,
                    m.year,
                    self.art(&tmdb_size(&m.icon, "w342")),
                    h.as_ref().is_some_and(|h| h.finished),
                );
                if let Some(h) = h.filter(|h| !h.finished) {
                    c.progress = frac(h.pos, h.total);
                }
                c
            }),
            (Source::Trex, Kind::Show) => self.trex_show(&item.id)?.map(|s| {
                card(
                    s.title,
                    s.year,
                    self.art(&tmdb_size(&s.cover, "w342")),
                    false,
                )
            }),
            (Source::Jellyfin, Kind::Episode) => self.jf_episode_for(profile, &item.id)?.map(|e| {
                let mut c = card(e.series_name.clone(), None, self.art(&e.thumb), e.played);
                c.sub = se(e.season, e.episode);
                c.episode = Some((e.season, e.episode));
                c.progress = frac(e.position_secs, e.runtime_secs);
                c
            }),
            (Source::Trex, Kind::Episode) => match self.trex_episode(&item.id)? {
                Some(e) => {
                    let show = self.trex_show(&e.series_id.to_string())?;
                    let mut c = card(
                        show.map(|s| s.title).unwrap_or_default(),
                        None,
                        self.art(&e.thumb),
                        false,
                    );
                    c.sub = se(e.season, e.episode);
                    c.episode = Some((e.season, e.episode));
                    Some(c)
                }
                None => None,
            },
        })
    }

    // ------------------------------------------------------------------ home

    /// Everything on Home: Spotlight, then My List, Continue watching, Daily Picks, Today's
    /// Theme, Picked for Profile, Trending movies, Trending shows, New movies, New shows.
    /// Computed rows are filtered per profile against [`Store::profile_watched_keys`],
    /// cross-row deduplicated, and trimmed to whole rows of 8 (at most 16). Empty rows are
    /// left out.
    pub fn home(&self, profile: ProfileId) -> Result<Home> {
        let watched = self.profile_watched_keys(profile)?;
        let spotlight = self.spotlight_with_watched(&watched)?;
        let mut shown_tkeys = HashSet::new();
        for s in &spotlight {
            let (_, keys) = crate::discover::item_keys(self, &s.item);
            shown_tkeys.extend(keys);
        }

        let mut rows = Vec::new();
        let ml = self.my_list(profile)?;
        if !ml.is_empty() {
            rows.push(Row {
                id: "my_list",
                title: "My List".into(),
                kind: RowKind::Poster,
                items: ml,
            });
        }
        let cw = self.continue_watching(profile)?;
        if !cw.is_empty() {
            rows.push(Row {
                id: "continue",
                title: "Continue watching".into(),
                kind: RowKind::Landscape,
                items: cw,
            });
        }

        let dp_refs = self.home_row("daily_picks")?;
        let dp_items = self.filter_home_row(profile, &dp_refs, &watched, &mut shown_tkeys)?;
        if !dp_items.is_empty() {
            rows.push(Row {
                id: "daily_picks",
                title: "Daily Picks".into(),
                kind: RowKind::Poster,
                items: dp_items,
            });
        }

        let dt_refs = self.home_row("daily_theme")?;
        let dt_items = self.filter_home_row(profile, &dt_refs, &watched, &mut shown_tkeys)?;
        if !dt_items.is_empty() {
            let title = self
                .meta("daily_theme_title")?
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Today's Theme".into());
            rows.push(Row {
                id: "daily_theme",
                title,
                kind: RowKind::Poster,
                items: dt_items,
            });
        }

        let pp_refs = self.profile_home_row(profile, "profile_picks")?;
        let pp_items = self.filter_home_row(profile, &pp_refs, &watched, &mut shown_tkeys)?;
        if !pp_items.is_empty() {
            let profile_name = self
                .profile(profile)?
                .map(|p| p.name)
                .unwrap_or_else(|| "You".into());
            rows.push(Row {
                id: "profile_picks",
                title: format!("Picked for {profile_name}"),
                kind: RowKind::Poster,
                items: pp_items,
            });
        }

        for (id, kind, title) in [
            ("trex_movie_trend", Kind::Movie, "Trending movies"),
            ("trex_show_trend", Kind::Show, "Trending shows"),
            ("trex_movie_new", Kind::Movie, "New movies"),
            ("trex_show_new", Kind::Show, "New shows"),
        ] {
            let mut refs = self.home_row(id)?;
            if refs.is_empty() && id.ends_with("_new") {
                refs = self.trex_newest(kind, crate::rows::ROW_BUF)?;
            }
            let items = self.filter_home_row(profile, &refs, &watched, &mut shown_tkeys)?;
            if !items.is_empty() {
                rows.push(Row {
                    id,
                    title: title.into(),
                    kind: RowKind::Poster,
                    items,
                });
            }
        }
        Ok(Home { spotlight, rows })
    }

    fn filter_home_row(
        &self,
        profile: ProfileId,
        raw_refs: &[ItemRef],
        watched: &HashSet<String>,
        shown_tkeys: &mut HashSet<String>,
    ) -> Result<Vec<Card>> {
        if raw_refs.is_empty() {
            return Ok(Vec::new());
        }
        let mut row_keys = HashSet::new();
        let mut surviving: Vec<(Card, HashSet<String>)> = Vec::new();
        for r in raw_refs {
            let (_, keys) = crate::discover::item_keys(self, r);
            if !keys.is_disjoint(watched)
                || !keys.is_disjoint(shown_tkeys)
                || !keys.is_disjoint(&row_keys)
            {
                continue;
            }
            if let Some(mut c) = self.card(profile, r)? {
                c.image = self.art(&wall_poster(&c.image));
                row_keys.extend(keys.iter().cloned());
                surviving.push((c, keys));
                if surviving.len() >= ROW_MAX {
                    break;
                }
            }
        }
        if surviving.len() >= 8 {
            let n = surviving.len().min(ROW_MAX);
            surviving.truncate(n - n % 8);
        } else if raw_refs.len() >= 8 {
            return Ok(Vec::new());
        }
        let mut cards = Vec::with_capacity(surviving.len());
        for (c, keys) in surviving {
            shown_tkeys.extend(keys);
            cards.push(c);
        }
        Ok(cards)
    }

    /// Unfiltered poster cards of a computed Trex row (`trex_{movie,show}_{new,trend}`) for
    /// Trex browse; caps at [`ROW_MAX`] using [`crate::rows::trim8`] when `>= 8`.
    fn trex_browse_row(&self, profile: ProfileId, row: &str, kind: Kind) -> Result<Vec<Card>> {
        let mut refs = self.home_row(row)?;
        if refs.is_empty() && row.ends_with("_new") {
            refs = self.trex_newest(kind, ROW_MAX)?;
        }
        let mut items = Vec::new();
        for r in &refs {
            if let Some(mut c) = self.card(profile, r)? {
                c.image = self.art(&wall_poster(&c.image));
                items.push(c);
            }
        }
        if items.len() >= 8 {
            Ok(crate::rows::trim8(items))
        } else if refs.len() < 8 {
            Ok(items)
        } else {
            Ok(Vec::new())
        }
    }

    fn spotlight_with_watched(&self, watched: &HashSet<String>) -> Result<Vec<Spot>> {
        let mut out = Vec::new();
        for item in self.home_row("spotlight")? {
            if out.len() >= crate::rows::SPOT_N {
                break;
            }
            let (_, keys) = crate::discover::item_keys(self, &item);
            if !keys.is_disjoint(watched) {
                continue;
            }
            if let Some(d) = self.details(ProfileId::DEFAULT, &item)? {
                out.push(Spot {
                    item,
                    title: d.title,
                    meta: d.meta,
                    ratings: d.ratings,
                    fileinfo: d.fileinfo,
                    plot: d.plot,
                    backdrop: d.backdrop,
                    logo: d.logo,
                });
            }
        }
        Ok(out)
    }

    /// Spotlight slides for `profile` (computed by sync from Trakt trending/weekly and
    /// Jellyfin additions), filtered against `profile`'s watched titles and capped at
    /// [`crate::rows::SPOT_N`].
    pub fn spotlight_for(&self, profile: ProfileId) -> Result<Vec<Spot>> {
        let watched = self.profile_watched_keys(profile)?;
        self.spotlight_with_watched(&watched)
    }

    /// Spotlight slides for [`ProfileId::DEFAULT`] (backwards-compatible wrapper around
    /// [`Store::spotlight_for`]).
    pub fn spotlight(&self) -> Result<Vec<Spot>> {
        self.spotlight_for(ProfileId::DEFAULT)
    }

    /// `profile`'s My List, most recently added first.
    pub fn my_list(&self, profile: ProfileId) -> Result<Vec<Card>> {
        let mut st = self.conn.prepare_cached(
            "SELECT source, kind, id, title, poster, year FROM my_list WHERE profile=? ORDER BY added DESC",
        )?;
        let rows = st
            .query_map([profile.0], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<i32>>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Vec::new();
        for (s, k, id, title, poster, year) in rows {
            let (Some(s), Some(k)) = (Source::parse(&s), Kind::parse(&k)) else {
                continue;
            };
            let item = ItemRef::new(s, k, id);
            // Prefer live data; fall back to what was saved (the item may have left the catalogue).
            match self.card(profile, &item)? {
                Some(c) => out.push(c),
                None => out.push(Card {
                    item,
                    title,
                    sub: String::new(),
                    year,
                    image: self.art(&poster),
                    progress: 0.0,
                    watched: false,
                    episode: None,
                }),
            }
        }
        Ok(out)
    }

    /// Continue Watching for `profile`, from its own history (both sources), newest activity
    /// first: in-progress movies; per show its most recent episode record, in progress, or
    /// when finished the next episode in order (for Jellyfin the next one not finished; none
    /// left → the show is left out).
    pub fn continue_watching(&self, profile: ProfileId) -> Result<Vec<Card>> {
        let mut out: Vec<(i64, Card)> = Vec::new();
        let mut jf_shows: HashSet<String> = HashSet::new();
        for h in self.all_history(profile)? {
            if h.source == Source::Jellyfin.as_str() {
                if let Some(c) = self.jf_continue_card(profile, &h, &mut jf_shows)? {
                    out.push((h.updated, c));
                }
                continue;
            }
            if h.source != Source::Trex.as_str() {
                continue;
            }
            if h.kind == "movie" {
                if h.finished {
                    continue;
                }
                let Some(m) = self.trex_movie(&h.id)? else {
                    continue;
                };
                let bd = self.trex_backdrop("movie", &h.id)?;
                let img = if bd.is_empty() {
                    tmdb_size(&m.icon, "w342")
                } else {
                    bd
                };
                out.push((
                    h.updated,
                    Card {
                        item: ItemRef::trex(Kind::Movie, h.id.clone()),
                        title: m.title,
                        sub: left(h.pos, h.total),
                        year: m.year,
                        image: self.art(&img),
                        progress: frac(h.pos, h.total),
                        watched: false,
                        episode: None,
                    },
                ));
            } else if h.kind == "episode" {
                let Ok(sid) = h.series_id.parse::<i64>() else {
                    continue;
                };
                let Some(show) = self.trex_show(&h.series_id)? else {
                    continue;
                };
                let (ep, progress) = if h.finished {
                    match self.trex_next_episode(sid, h.season, h.episode)? {
                        Some(e) => (e, 0.0),
                        None => continue,
                    }
                } else {
                    match self.trex_episode(&h.id)? {
                        Some(e) => (e, frac(h.pos, h.total)),
                        None => (
                            TrexEp {
                                id: h.id.clone(),
                                series_id: sid,
                                season: h.season,
                                episode: h.episode,
                                title: String::new(),
                                plot: String::new(),
                                thumb: String::new(),
                                duration_secs: h.total,
                                ext: String::new(),
                                fileinfo: String::new(),
                            },
                            frac(h.pos, h.total),
                        ),
                    }
                };
                let img = [
                    ep.thumb.clone(),
                    tmdb_size(&show.backdrop, "w780"),
                    tmdb_size(&show.cover, "w342"),
                ]
                .into_iter()
                .find(|s| !s.is_empty())
                .unwrap_or_default();
                out.push((
                    h.updated,
                    Card {
                        item: ItemRef::trex(Kind::Episode, ep.id.clone()),
                        title: show.title,
                        sub: se(ep.season, ep.episode),
                        year: None,
                        image: self.art(&img),
                        progress,
                        watched: false,
                        episode: Some((ep.season, ep.episode)),
                    },
                ));
            }
        }
        out.sort_by_key(|c| std::cmp::Reverse(c.0));
        Ok(out.into_iter().map(|(_, c)| c).take(CONTINUE_MAX).collect())
    }

    /// The Continue Watching card of a Jellyfin history record; for episodes only the first
    /// (most recent) record of each show counts, tracked in `seen`.
    fn jf_continue_card(
        &self,
        profile: ProfileId,
        h: &Hist,
        seen: &mut HashSet<String>,
    ) -> Result<Option<Card>> {
        if h.kind == "movie" {
            if h.finished {
                return Ok(None);
            }
            let Some(m) = self.jf(&h.id)?.filter(|m| m.kind == "movie") else {
                return Ok(None);
            };
            let img = if m.backdrop.is_empty() {
                &m.poster
            } else {
                &m.backdrop
            };
            let total = total_or(h.total, m.runtime_secs);
            return Ok(Some(Card {
                item: ItemRef::jf(Kind::Movie, h.id.clone()),
                title: m.title,
                sub: left(h.pos, total),
                year: m.year,
                image: self.art(img),
                progress: frac(h.pos, total),
                watched: false,
                episode: None,
            }));
        }
        if h.kind != "episode" {
            return Ok(None);
        }
        let Some(cur) = self.jf_episode(&h.id)? else {
            return Ok(None);
        };
        if !seen.insert(cur.series_id.clone()) {
            return Ok(None);
        }
        let (ep, pos, total) = if h.finished {
            let next = self.jf_eps(profile, &cur.series_id)?.into_iter().find(|e| {
                e.season > 0 && (e.season, e.episode) > (cur.season, cur.episode) && !e.played
            });
            match next {
                Some(e) => {
                    let (p, t) = (e.position_secs, e.runtime_secs);
                    (e, p, t)
                }
                None => return Ok(None),
            }
        } else {
            let t = total_or(h.total, cur.runtime_secs);
            (cur, h.pos, t)
        };
        let img = if ep.thumb.is_empty() {
            self.jf(&ep.series_id)?
                .map(|s| s.backdrop)
                .unwrap_or_default()
        } else {
            ep.thumb.clone()
        };
        Ok(Some(Card {
            item: ItemRef::jf(Kind::Episode, ep.id),
            title: ep.series_name,
            sub: se(ep.season, ep.episode),
            year: None,
            image: self.art(&img),
            progress: frac(pos, total),
            watched: false,
            episode: Some((ep.season, ep.episode)),
        }))
    }

    fn trex_next_episode(&self, sid: i64, season: i32, episode: i32) -> Result<Option<TrexEp>> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {TREX_EP_COLS} FROM trex_episodes WHERE series_id=?1 AND season > 0
                 AND (season > ?2 OR (season = ?2 AND episode > ?3)) ORDER BY season, episode LIMIT 1"
            ))?
            .query_row(params![sid, season, episode], trex_ep)
            .optional()
    }

    /// The episode after `episode` in season/episode order, rolling over into the next
    /// season; specials (season 0) are never next. `None` at the end of the show, for unknown
    /// episodes and for anything that is not an episode. The same for every profile.
    pub fn next_episode(&self, episode: &ItemRef) -> Result<Option<NextEpisode>> {
        if episode.kind != Kind::Episode {
            return Ok(None);
        }
        match episode.source {
            Source::Jellyfin => {
                let Some(cur) = self.jf_episode(&episode.id)? else {
                    return Ok(None);
                };
                let next = self
                    .conn
                    .prepare_cached(&format!(
                        "SELECT {JF_EP_COLS} FROM jellyfin_episodes WHERE series_id=?1 AND season > 0
                         AND (season > ?2 OR (season = ?2 AND episode > ?3)) ORDER BY season, episode LIMIT 1"
                    ))?
                    .query_row(params![cur.series_id, cur.season, cur.episode], jf_ep)
                    .optional()?;
                let Some(e) = next else {
                    return Ok(None);
                };
                let show = self.jf(&e.series_id)?;
                let thumb = if e.thumb.is_empty() {
                    show.as_ref()
                        .map(|s| s.backdrop.clone())
                        .unwrap_or_default()
                } else {
                    e.thumb.clone()
                };
                let show_title = match show {
                    Some(s) if e.series_name.is_empty() => s.title,
                    _ => e.series_name.clone(),
                };
                Ok(Some(NextEpisode {
                    item: ItemRef::jf(Kind::Episode, e.id),
                    show_title,
                    season: e.season,
                    episode: e.episode,
                    title: e.title,
                    thumb: Some(self.art(&thumb)).filter(|t| !t.is_empty()),
                }))
            }
            Source::Trex => {
                let Some(cur) = self.trex_episode(&episode.id)? else {
                    return Ok(None);
                };
                let Some(e) = self.trex_next_episode(cur.series_id, cur.season, cur.episode)?
                else {
                    return Ok(None);
                };
                let show = self.trex_show(&e.series_id.to_string())?;
                let thumb = if e.thumb.is_empty() {
                    show.as_ref()
                        .map(|s| tmdb_size(&s.backdrop, "w780"))
                        .unwrap_or_default()
                } else {
                    e.thumb.clone()
                };
                Ok(Some(NextEpisode {
                    item: ItemRef::trex(Kind::Episode, e.id),
                    show_title: show.map(|s| s.title).unwrap_or_default(),
                    season: e.season,
                    episode: e.episode,
                    title: e.title,
                    thumb: Some(self.art(&thumb)).filter(|t| !t.is_empty()),
                }))
            }
        }
    }

    fn trex_backdrop(&self, kind: &str, id: &str) -> Result<String> {
        Ok(match self.trex_details(kind, id)? {
            Some((_, info)) => tmdb_size(&first_url(info.get("backdrop_path")), "w1280"),
            None => String::new(),
        })
    }

    // ------------------------------------------------------------------ Jellyfin page

    /// Jellyfin poster wall (`Kind::Movie` or `Kind::Show`) with `profile`'s watch state.
    pub fn jellyfin_wall(
        &self,
        profile: ProfileId,
        kind: Kind,
        sort: WallSort,
    ) -> Result<Vec<Card>> {
        let order = match sort {
            WallSort::Title => "sort_name COLLATE NOCASE",
            WallSort::DateAdded => "date_added DESC, sort_name COLLATE NOCASE",
            WallSort::Year => "year DESC, sort_name COLLATE NOCASE",
        };
        let k = if kind == Kind::Show { "show" } else { "movie" };
        let mut st = self.conn.prepare_cached(&format!(
            "SELECT {JF_COLS} FROM jellyfin_items WHERE kind=? ORDER BY {order}"
        ))?;
        let items = st
            .query_map([k], jf_item)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // (watched, pos, total) per item id, in one statement for the whole wall.
        let mut state: HashMap<String, (bool, i64, i64)> = HashMap::new();
        if kind == Kind::Show {
            let mut st = self.conn.prepare_cached(
                "SELECT e.series_id, COUNT(*), COALESCE(SUM(w.finished = 1), 0) FROM jellyfin_episodes e
                 LEFT JOIN watch_history w ON w.profile = ?1 AND w.source = 'jf' AND w.kind = 'episode' AND w.id = e.id
                 WHERE e.season > 0 GROUP BY e.series_id",
            )?;
            let rows = st.query_map([profile.0], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?;
            for row in rows {
                let (sid, n, done) = row?;
                state.insert(sid, (n > 0 && n == done, 0, 0));
            }
        } else {
            let mut st = self.conn.prepare_cached(
                "SELECT id, finished, pos, total FROM watch_history WHERE profile=? AND source='jf' AND kind='movie'",
            )?;
            let rows = st.query_map([profile.0], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, bool>(1)?,
                    r.get(2)?,
                    r.get(3)?,
                ))
            })?;
            for row in rows {
                let (id, f, p, t) = row?;
                state.insert(id, (f, p, t));
            }
        }
        Ok(items
            .into_iter()
            .map(|j| {
                let (watched, pos, total) = state.get(&j.id).copied().unwrap_or_default();
                Card {
                    item: ItemRef::jf(kind, j.id.clone()),
                    sub: String::new(),
                    year: j.year,
                    image: j.poster.clone(),
                    progress: if watched {
                        0.0
                    } else {
                        frac(pos, total_or(total, j.runtime_secs))
                    },
                    watched,
                    episode: None,
                    title: j.title,
                }
            })
            .collect())
    }

    // ------------------------------------------------------------------ Trex page

    /// Default Trex view: the `New` and `Trending` rows for `kind` (Movie or Show), with
    /// `profile`'s watch state.
    pub fn trex_browse(&self, profile: ProfileId, kind: Kind) -> Result<Vec<Row>> {
        let k = if kind == Kind::Show { "show" } else { "movie" };
        let mut rows = Vec::new();
        for (id, row, title) in [
            ("trex_new", format!("trex_{k}_new"), "New"),
            ("trex_trending", format!("trex_{k}_trend"), "Trending"),
        ] {
            let items = self.trex_browse_row(profile, &row, kind)?;
            if !items.is_empty() {
                rows.push(Row {
                    id,
                    title: title.into(),
                    kind: RowKind::Poster,
                    items,
                });
            }
        }
        Ok(rows)
    }

    /// Newest non-CAM titles with a poster, one copy per title (fallback New row before the
    /// first full sync has computed one).
    pub fn trex_newest(&self, kind: Kind, limit: usize) -> Result<Vec<ItemRef>> {
        let (sql, k) = if kind == Kind::Show {
            ("SELECT series_id FROM trex_series WHERE canon=1 AND pref<2 AND cover!='' ORDER BY last_modified DESC LIMIT ?", Kind::Show)
        } else {
            ("SELECT stream_id FROM trex_movies WHERE canon=1 AND pref<2 AND icon!='' ORDER BY added DESC LIMIT ?", Kind::Movie)
        };
        let mut st = self.conn.prepare_cached(&self.g(sql)?)?;
        let ids = st
            .query_map([limit as i64], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids
            .into_iter()
            .map(|id| ItemRef::trex(k, id.to_string()))
            .collect())
    }

    /// Category filter options, by name.
    pub fn trex_categories(&self, kind: Kind) -> Result<Vec<Category>> {
        let k = if kind == Kind::Show { "show" } else { "movie" };
        let mut st = self.conn.prepare_cached(&self.g(
            "SELECT id, name FROM trex_categories WHERE kind=? ORDER BY name COLLATE NOCASE",
        )?)?;
        let rows = st.query_map([k], |r| {
            Ok(Category {
                id: r.get(0)?,
                name: r.get(1)?,
            })
        })?;
        rows.collect()
    }

    /// Year filter options, newest first.
    pub fn trex_years(&self, kind: Kind) -> Result<Vec<i32>> {
        let sql = if kind == Kind::Show {
            "SELECT DISTINCT year FROM trex_series WHERE year IS NOT NULL ORDER BY year DESC"
        } else {
            "SELECT DISTINCT year FROM trex_movies WHERE year IS NOT NULL ORDER BY year DESC"
        };
        let mut st = self.conn.prepare_cached(&self.g(sql)?)?;
        let rows = st.query_map([], |r| r.get(0))?;
        rows.collect()
    }

    // ------------------------------------------------------------------ Live TV

    fn channels(&self, sql: &str, arg: Option<&str>) -> Result<Vec<Channel>> {
        let mut st = self.conn.prepare_cached(sql)?;
        let map = |r: &SqlRow| -> rusqlite::Result<(Channel, String)> {
            Ok((
                Channel {
                    stream_id: r.get(0)?,
                    name: r.get(1)?,
                    num: r.get(2)?,
                    icon: r.get(3)?,
                    picon: None,
                    group_id: r.get(4)?,
                    epg_id: r.get(5)?,
                },
                r.get(6)?,
            ))
        };
        let rows = match arg {
            Some(a) => st
                .query_map([a], map)?
                .collect::<rusqlite::Result<Vec<_>>>()?,
            None => st
                .query_map([], map)?
                .collect::<rusqlite::Result<Vec<_>>>()?,
        };
        Ok(rows
            .into_iter()
            .map(|(mut c, ckey)| {
                c.picon = self.picon(&ckey);
                c
            })
            .collect())
    }

    /// Favourite channels in row order.
    pub fn live_favourites(&self) -> Result<Vec<Channel>> {
        self.channels(
            "SELECT c.stream_id, c.name, c.num, c.icon, c.group_id, c.epg_id, c.ckey FROM live_favourites f
             JOIN live_channels c ON c.stream_id = f.stream_id ORDER BY f.pos",
            None,
        )
    }

    /// Channel groups with their channel count and up to two logos of distinct channels.
    pub fn live_groups(&self) -> Result<Vec<LiveGroup>> {
        let mut st = self.conn.prepare_cached(
            "SELECT g.id, g.name, (SELECT COUNT(*) FROM live_channels c WHERE c.group_id = g.id) FROM live_groups g ORDER BY g.sort",
        )?;
        let groups = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut logo_st = self
            .conn
            .prepare_cached("SELECT ckey, icon FROM live_channels WHERE group_id=? AND icon != '' ORDER BY sort LIMIT 40")?;
        let mut out = Vec::new();
        for (id, name, count) in groups {
            let mut logos: Vec<String> = Vec::new();
            let mut seen: Vec<String> = Vec::new();
            let rows = logo_st.query_map([&id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (ckey, icon) = row?;
                if seen.contains(&ckey) || logos.contains(&icon) {
                    continue;
                }
                seen.push(ckey.clone());
                logos.push(self.picon(&ckey).unwrap_or(icon));
                if logos.len() == 2 {
                    break;
                }
            }
            out.push(LiveGroup {
                id,
                name,
                count: count as u32,
                logos,
            });
        }
        Ok(out)
    }

    /// Channels of one group, in provider order.
    pub fn live_channels(&self, group_id: &str) -> Result<Vec<Channel>> {
        self.channels(
            "SELECT stream_id, name, num, icon, group_id, epg_id, ckey FROM live_channels WHERE group_id=? ORDER BY sort",
            Some(group_id),
        )
    }

    // ------------------------------------------------------------------ Info

    /// Info page data for a movie, show or episode; `None` when the item is unknown.
    ///
    /// Cast without a single photo (always so for Trex) is replaced by Trakt's people, and a
    /// missing logo by Trakt's clearlogo, once [`crate::people::ensure`] has cached them;
    /// until then (and when they are older than their TTL) the page is `stale`.
    pub fn details(&self, profile: ProfileId, item: &ItemRef) -> Result<Option<Details>> {
        let in_list = self.in_my_list(profile, item)?;
        let logo_extra = self.logo_for(item)?;
        let mut d = self.own_details(profile, item)?;
        if let Some(d) = d.as_mut() {
            d.in_my_list = in_list;
            let (want_people, want_logo) = trakt_wants(d);
            if want_people {
                let tp = people::cached_people(self, item);
                if !tp.is_empty() {
                    d.cast = tp;
                }
            }
            if d.logo.is_empty() {
                d.logo = self.art(&logo_extra);
            }
            d.stale |= (want_people && people::due(self, &people::people_key(item)))
                || (want_logo && people::due(self, &people::logo_key(item)));
        }
        Ok(d)
    }

    /// Whether `item`'s Info page wants Trakt `(people, logo)`: its own cast has no photo,
    /// or it has no logo of its own.
    pub fn trakt_wants(&self, item: &ItemRef) -> Result<(bool, bool)> {
        // Cast and logo do not depend on the profile.
        Ok(self
            .own_details(ProfileId::DEFAULT, item)?
            .as_ref()
            .map(trakt_wants)
            .unwrap_or((false, false)))
    }

    /// Details from the item's own source only (no Trakt fill-ins).
    fn own_details(&self, profile: ProfileId, item: &ItemRef) -> Result<Option<Details>> {
        match (item.source, item.kind) {
            (Source::Jellyfin, Kind::Movie | Kind::Show) => self.jf_details(profile, item),
            (Source::Jellyfin, Kind::Episode) => self.jf_episode_details(profile, item),
            (Source::Trex, Kind::Movie) => self.trex_movie_details(profile, item),
            (Source::Trex, Kind::Show) => self.trex_show_details(profile, item),
            (Source::Trex, Kind::Episode) => self.trex_episode_details(profile, item),
        }
    }

    fn base_details(item: &ItemRef, title: String, year: Option<i32>) -> Details {
        Details {
            item: item.clone(),
            title,
            year,
            runtime_mins: 0,
            genres: String::new(),
            meta: String::new(),
            ratings: Ratings::default(),
            fileinfo: String::new(),
            plot: String::new(),
            poster: String::new(),
            backdrop: String::new(),
            logo: String::new(),
            watched: false,
            resume_secs: 0,
            progress: 0.0,
            in_my_list: false,
            play_label: "Play".into(),
            play: Some(item.clone()),
            seasons: Vec::new(),
            cast: Vec::new(),
            imdb: None,
            tmdb: None,
            stale: false,
        }
    }

    fn jf_details(&self, profile: ProfileId, item: &ItemRef) -> Result<Option<Details>> {
        let Some(j) = self.jf(&item.id)? else {
            return Ok(None);
        };
        let (md, md_due) = self.mdb(item.kind, j.imdb.as_deref(), j.tmdb.as_deref())?;
        let mut d = Store::base_details(item, j.title.clone(), j.year);
        let year = j.year.map(|y| y.to_string()).unwrap_or_default();
        d.genres = genres_str(&split_genres(&j.genres), 2);
        d.plot = j.overview.clone();
        d.poster = self.art(&j.poster);
        d.backdrop = self.art(&j.backdrop);
        d.logo = self.art(&j.logo);
        d.fileinfo = j.fileinfo.clone();
        d.imdb = j.imdb.clone();
        d.tmdb = j.tmdb.clone();
        d.stale = md_due;
        d.cast = serde_json::from_str::<Vec<Value>>(&j.people)
            .unwrap_or_default()
            .iter()
            .map(|p| Person {
                name: str_of(p, "name"),
                role: str_of(p, "role"),
                image: str_of(p, "image"),
            })
            .filter(|p| !p.name.is_empty())
            .collect();
        if let Some(md) = &md {
            d.ratings = md.ratings.clone();
            if d.plot.is_empty() {
                d.plot = md.plot.clone();
            }
        }
        if j.kind == "show" {
            let eps = self.jf_eps(profile, &j.id)?;
            let mut seasons: Vec<i32> = eps.iter().map(|e| e.season).filter(|s| *s > 0).collect();
            seasons.dedup();
            let n = if seasons.is_empty() {
                j.season_count as usize
            } else {
                seasons.len()
            };
            let ns = if n == 0 {
                String::new()
            } else {
                format!("{n} season{}", if n == 1 { "" } else { "s" })
            };
            d.meta = meta_line(&[&year, &ns, &d.genres]);
            d.seasons = seasons;
            d.watched = all_watched(&eps);
            match pick_next(&eps) {
                Some(e) => {
                    let verb = if e.position_secs > 0 {
                        "Resume"
                    } else {
                        "Play"
                    };
                    d.play_label = format!("{verb} S{} · E{}", e.season, e.episode);
                    d.play = Some(ItemRef::jf(Kind::Episode, e.id.clone()));
                    d.resume_secs = e.position_secs;
                    d.progress = frac(e.position_secs, e.runtime_secs);
                    if !e.fileinfo.is_empty() {
                        d.fileinfo = e.fileinfo.clone();
                    }
                }
                None => {
                    d.play = eps
                        .iter()
                        .find(|e| e.season > 0)
                        .map(|e| ItemRef::jf(Kind::Episode, e.id.clone()));
                }
            }
        } else {
            d.runtime_mins = (j.runtime_secs + 30) / 60;
            d.meta = meta_line(&[&year, &fmt_runtime(d.runtime_mins), &d.genres]);
            if let Some(h) = self.history(profile, Source::Jellyfin, "movie", &j.id)? {
                d.watched = h.finished;
                if !h.finished && h.pos > 0 {
                    d.play_label = "Resume".into();
                    d.resume_secs = h.pos;
                    d.progress = frac(h.pos, total_or(h.total, j.runtime_secs));
                }
            }
        }
        Ok(Some(d))
    }

    fn jf_episode_details(&self, profile: ProfileId, item: &ItemRef) -> Result<Option<Details>> {
        let Some(e) = self.jf_episode_for(profile, &item.id)? else {
            return Ok(None);
        };
        let show = self.jf(&e.series_id)?;
        let mut d = Store::base_details(item, e.title.clone(), show.as_ref().and_then(|s| s.year));
        d.runtime_mins = (e.runtime_secs + 30) / 60;
        d.meta = meta_line(&[&se(e.season, e.episode), &fmt_runtime(d.runtime_mins)]);
        d.plot = e.overview.clone();
        d.fileinfo = e.fileinfo.clone();
        d.watched = e.played;
        d.poster = self.art(&e.thumb);
        if let Some(s) = show {
            d.backdrop = self.art(&s.backdrop);
            d.logo = self.art(&s.logo);
        }
        if e.position_secs > 0 && !e.played {
            d.play_label = "Resume".into();
            d.resume_secs = e.position_secs;
            d.progress = frac(e.position_secs, e.runtime_secs);
        }
        Ok(Some(d))
    }

    fn trex_movie_details(&self, profile: ProfileId, item: &ItemRef) -> Result<Option<Details>> {
        let Some(m) = self.trex_movie(&item.id)? else {
            return Ok(None);
        };
        let info = self.trex_details("movie", &item.id)?;
        let details_due = info.as_ref().is_none_or(|(f, _)| now() - f >= DETAILS_TTL);
        let info = info.map(|(_, v)| v).unwrap_or(Value::Null);
        let imdb = Some(str_of(&info, "imdb_id")).filter(|s| s.starts_with("tt"));
        let tmdb = m
            .tmdb
            .clone()
            .or_else(|| Some(str_of(&info, "tmdb_id")).filter(|s| !s.is_empty() && s != "0"));
        let (md, md_due) = self.mdb(Kind::Movie, imdb.as_deref(), tmdb.as_deref())?;
        let mut d = Store::base_details(item, m.title.clone(), m.year);
        let year = m.year.map(|y| y.to_string()).unwrap_or_default();
        let md_genres = md.as_ref().map(|x| x.genres.clone()).unwrap_or_default();
        d.genres = if md_genres.is_empty() {
            genres_str(&split_genres(&str_of(&info, "genre")), 2)
        } else {
            genres_str(&md_genres, 2)
        };
        let info_runtime = info
            .get("duration_secs")
            .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
            .unwrap_or(0);
        d.runtime_mins = md
            .as_ref()
            .map(|x| x.runtime)
            .filter(|r| *r > 0)
            .unwrap_or((info_runtime + 30) / 60);
        d.meta = meta_line(&[&year, &fmt_runtime(d.runtime_mins), &d.genres]);
        d.plot = md
            .as_ref()
            .map(|x| x.plot.clone())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| {
                let p = str_of(&info, "plot");
                if p.is_empty() {
                    str_of(&info, "description")
                } else {
                    p
                }
            });
        d.fileinfo = fileinfo_probe(&info);
        let bd = md
            .as_ref()
            .map(|x| x.backdrop.clone())
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| first_url(info.get("backdrop_path")));
        d.backdrop = self.art(&tmdb_size(&bd, "w1280"));
        let poster = if m.icon.is_empty() {
            md.as_ref().map(|x| x.poster.clone()).unwrap_or_default()
        } else {
            m.icon.clone()
        };
        d.poster = self.art(&tmdb_size(&poster, "w342"));
        d.cast = trex_cast(&info);
        if let Some(md) = md {
            d.ratings = md.ratings;
        }
        d.imdb = imdb;
        d.tmdb = tmdb;
        d.stale = details_due || md_due;
        if let Some(h) = self.history(profile, Source::Trex, "movie", &item.id)? {
            d.watched = h.finished;
            if !h.finished && h.pos > 0 {
                d.play_label = "Resume".into();
                d.resume_secs = h.pos;
                d.progress = frac(h.pos, h.total);
            }
        }
        Ok(Some(d))
    }

    fn trex_show_details(&self, profile: ProfileId, item: &ItemRef) -> Result<Option<Details>> {
        let Some(s) = self.trex_show(&item.id)? else {
            return Ok(None);
        };
        let info = self.trex_details("show", &item.id)?;
        let details_due = info.as_ref().is_none_or(|(f, _)| now() - f >= DETAILS_TTL);
        let info = info.map(|(_, v)| v).unwrap_or(Value::Null);
        let (md, md_due) = self.mdb(Kind::Show, None, s.tmdb.as_deref())?;
        let eps = self.trex_eps(s.series_id)?;
        let mut d = Store::base_details(item, s.title.clone(), s.year);
        let year = s.year.map(|y| y.to_string()).unwrap_or_default();
        let mut seasons: Vec<i32> = eps.iter().map(|e| e.season).filter(|n| *n > 0).collect();
        seasons.dedup();
        let n = seasons.len();
        let ns = if n == 0 {
            String::new()
        } else {
            format!("{n} season{}", if n == 1 { "" } else { "s" })
        };
        let md_genres = md.as_ref().map(|x| x.genres.clone()).unwrap_or_default();
        d.genres = if md_genres.is_empty() {
            genres_str(&split_genres(&s.genre), 2)
        } else {
            genres_str(&md_genres, 2)
        };
        d.meta = meta_line(&[&year, &ns, &d.genres]);
        d.seasons = seasons;
        d.plot = md
            .as_ref()
            .map(|x| x.plot.clone())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| {
                if s.plot.is_empty() {
                    str_of(&info, "plot")
                } else {
                    s.plot.clone()
                }
            });
        let bd = md
            .as_ref()
            .map(|x| x.backdrop.clone())
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| {
                if s.backdrop.is_empty() {
                    first_url(info.get("backdrop_path"))
                } else {
                    s.backdrop.clone()
                }
            });
        d.backdrop = self.art(&tmdb_size(&bd, "w1280"));
        d.poster = self.art(&tmdb_size(&s.cover, "w342"));
        d.cast = trex_cast(&info);
        if let Some(md) = md {
            d.ratings = md.ratings;
        }
        d.tmdb = s.tmdb.clone();
        d.stale = details_due || md_due;
        // Play target: unfinished history episode, else the one after a finished one, else S1E1.
        let h = self.show_history(profile, Source::Trex, &item.id)?;
        let target = match &h {
            Some(h) if !h.finished => eps
                .iter()
                .find(|e| e.id == h.id)
                .cloned()
                .map(|e| (e, h.pos, h.total)),
            Some(h) => self
                .trex_next_episode(s.series_id, h.season, h.episode)?
                .map(|e| (e, 0, 0)),
            None => eps
                .iter()
                .find(|e| e.season > 0)
                .cloned()
                .map(|e| (e, 0, 0)),
        };
        d.watched = matches!(&h, Some(h) if h.finished) && target.is_none();
        match target {
            Some((e, pos, total)) => {
                let verb = if pos > 0 { "Resume" } else { "Play" };
                d.play_label = format!("{verb} S{} · E{}", e.season, e.episode);
                d.resume_secs = pos;
                d.progress = frac(pos, total);
                if !e.fileinfo.is_empty() {
                    d.fileinfo = e.fileinfo.clone();
                }
                d.play = Some(ItemRef::trex(Kind::Episode, e.id));
            }
            None => d.play = None,
        }
        Ok(Some(d))
    }

    fn trex_episode_details(&self, profile: ProfileId, item: &ItemRef) -> Result<Option<Details>> {
        let Some(e) = self.trex_episode(&item.id)? else {
            return Ok(None);
        };
        let show = self.trex_show(&e.series_id.to_string())?;
        let mut d = Store::base_details(item, e.title.clone(), show.as_ref().and_then(|s| s.year));
        d.runtime_mins = (e.duration_secs + 30) / 60;
        d.meta = meta_line(&[&se(e.season, e.episode), &fmt_runtime(d.runtime_mins)]);
        d.plot = e.plot.clone();
        d.fileinfo = e.fileinfo.clone();
        d.poster = self.art(&e.thumb);
        if let Some(s) = show {
            d.backdrop = self.art(&tmdb_size(&s.backdrop, "w1280"));
        }
        if let Some(h) = self.history(profile, Source::Trex, "episode", &item.id)? {
            d.watched = h.finished;
            if !h.finished && h.pos > 0 {
                d.play_label = "Resume".into();
                d.resume_secs = h.pos;
                d.progress = frac(h.pos, h.total);
            }
        }
        Ok(Some(d))
    }

    /// Season numbers of a show (specials last-free: season 0 is left out).
    pub fn seasons(&self, show: &ItemRef) -> Result<Vec<i32>> {
        let (sql, id): (&str, rusqlite::types::Value) = match show.source {
            Source::Jellyfin => (
                "SELECT DISTINCT season FROM jellyfin_episodes WHERE series_id=? AND season > 0 ORDER BY season",
                show.id.clone().into(),
            ),
            Source::Trex => (
                "SELECT DISTINCT season FROM trex_episodes WHERE series_id=? AND season > 0 ORDER BY season",
                show.id.parse::<i64>().unwrap_or(-1).into(),
            ),
        };
        let mut st = self.conn.prepare_cached(sql)?;
        let rows = st.query_map([id], |r| r.get(0))?;
        rows.collect()
    }

    /// Episodes of one season, in order. For Trex shows, episodes before the latest one in the
    /// local history count as watched (history keeps only the latest episode per show).
    pub fn episodes(
        &self,
        profile: ProfileId,
        show: &ItemRef,
        season: i32,
    ) -> Result<Vec<Episode>> {
        match show.source {
            Source::Jellyfin => Ok(self
                .jf_eps(profile, &show.id)?
                .into_iter()
                .filter(|e| e.season == season)
                .map(|e| Episode {
                    item: ItemRef::jf(Kind::Episode, e.id.clone()),
                    season: e.season,
                    episode: e.episode,
                    title: e.title,
                    plot: e.overview,
                    thumb: self.art(&e.thumb),
                    duration_secs: e.runtime_secs,
                    watched: e.played,
                    resume_secs: if e.played { 0 } else { e.position_secs },
                    progress: if e.played {
                        0.0
                    } else {
                        frac(e.position_secs, e.runtime_secs)
                    },
                    fileinfo: e.fileinfo,
                })
                .collect()),
            Source::Trex => {
                let Ok(sid) = show.id.parse::<i64>() else {
                    return Ok(Vec::new());
                };
                let h = self.show_history(profile, Source::Trex, &show.id)?;
                Ok(self
                    .trex_eps(sid)?
                    .into_iter()
                    .filter(|e| e.season == season)
                    .map(|e| {
                        let (mut watched, mut pos, mut total) = (false, 0, 0);
                        if let Some(h) = &h {
                            if h.id == e.id {
                                watched = h.finished;
                                if !h.finished {
                                    (pos, total) = (h.pos, h.total);
                                }
                            } else if (e.season, e.episode) < (h.season, h.episode) {
                                watched = true;
                            }
                        }
                        Episode {
                            item: ItemRef::trex(Kind::Episode, e.id.clone()),
                            season: e.season,
                            episode: e.episode,
                            title: e.title,
                            plot: e.plot,
                            thumb: self.art(&e.thumb),
                            duration_secs: e.duration_secs,
                            watched,
                            resume_secs: pos,
                            progress: frac(pos, total),
                            fileinfo: e.fileinfo,
                        }
                    })
                    .collect())
            }
        }
    }

    /// What Play starts for `item` (a show resolves to its next episode).
    pub fn play_target(&self, profile: ProfileId, item: &ItemRef) -> Result<Option<PlayTarget>> {
        let item = if item.kind == Kind::Show {
            match self.details(profile, item)?.and_then(|d| d.play) {
                Some(p) => p,
                None => return Ok(None),
            }
        } else {
            item.clone()
        };
        Ok(match (item.source, item.kind) {
            (Source::Jellyfin, Kind::Movie) => match self.jf(&item.id)? {
                Some(j) => {
                    let h = self.history(profile, Source::Jellyfin, "movie", &item.id)?;
                    Some(PlayTarget {
                        resume_secs: h
                            .as_ref()
                            .filter(|h| !h.finished)
                            .map(|h| h.pos)
                            .unwrap_or(0),
                        duration_secs: j.runtime_secs,
                        title: j.title,
                        ext: String::new(),
                        item: item.clone(),
                    })
                }
                None => None,
            },
            (Source::Jellyfin, _) => self.jf_episode_for(profile, &item.id)?.map(|e| PlayTarget {
                resume_secs: if e.played { 0 } else { e.position_secs },
                duration_secs: e.runtime_secs,
                title: format!("{} {}", e.series_name, se(e.season, e.episode)),
                ext: String::new(),
                item: item.clone(),
            }),
            (Source::Trex, Kind::Movie) => match self.trex_movie(&item.id)? {
                Some(m) => {
                    let h = self.history(profile, Source::Trex, "movie", &item.id)?;
                    Some(PlayTarget {
                        resume_secs: h
                            .as_ref()
                            .filter(|h| !h.finished)
                            .map(|h| h.pos)
                            .unwrap_or(0),
                        duration_secs: h.as_ref().map(|h| h.total).unwrap_or(0),
                        title: m.title,
                        ext: m.ext,
                        item: item.clone(),
                    })
                }
                None => None,
            },
            (Source::Trex, _) => match self.trex_episode(&item.id)? {
                Some(e) => {
                    let h = self.history(profile, Source::Trex, "episode", &item.id)?;
                    let show = self
                        .trex_show(&e.series_id.to_string())?
                        .map(|s| s.title)
                        .unwrap_or_default();
                    Some(PlayTarget {
                        resume_secs: h
                            .as_ref()
                            .filter(|h| !h.finished)
                            .map(|h| h.pos)
                            .unwrap_or(0),
                        duration_secs: e.duration_secs,
                        title: format!("{show} {}", se(e.season, e.episode)),
                        ext: e.ext,
                        item: item.clone(),
                    })
                }
                None => None,
            },
        })
    }

    /// True when `item` is in `profile`'s My List.
    pub fn in_my_list(&self, profile: ProfileId, item: &ItemRef) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT 1 FROM my_list WHERE profile=? AND source=? AND kind=? AND id=?",
            )?
            .query_row(
                params![profile.0, item.source.as_str(), item.kind.as_str(), item.id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// All canonical and ref keys (`tmdb:`, `imdb:`, `m:`, `ref:`) of titles watched by `profile`.
    ///
    /// Includes finished movies and any show with a finished or in-progress episode (or finished
    /// show) in `watch_history` for `profile`. For [`ProfileId::DEFAULT`], also unions played
    /// `jellyfin_items` and cached Trakt watched sets (`watched:movie`, `watched:show`).
    pub fn profile_watched_keys(&self, profile: ProfileId) -> Result<HashSet<String>> {
        let mut out = HashSet::new();
        {
            let mut st = self.conn.prepare_cached(
                "SELECT source, kind, id, series_id FROM watch_history
                 WHERE profile = ?1
                   AND (
                     (kind = 'movie' AND finished != 0)
                     OR (kind = 'episode' AND (finished != 0 OR pos > 0))
                     OR (kind = 'show' AND finished != 0)
                   )",
            )?;
            let rows = st
                .query_map([profile.0], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (source, kind, id, series_id) in rows {
                let Some(src) = Source::parse(&source) else {
                    continue;
                };
                let target = match kind.as_str() {
                    "movie" => Some(ItemRef::new(src, Kind::Movie, id)),
                    "show" => Some(ItemRef::new(src, Kind::Show, id)),
                    "episode" => {
                        let sid = if !series_id.is_empty() {
                            series_id
                        } else {
                            match src {
                                Source::Jellyfin => self
                                    .jf_episode(&id)?
                                    .map(|e| e.series_id)
                                    .unwrap_or_default(),
                                Source::Trex => self
                                    .trex_episode(&id)?
                                    .map(|e| e.series_id.to_string())
                                    .unwrap_or_default(),
                            }
                        };
                        if sid.is_empty() {
                            out.insert(format!("ref:{}:episode:{id}", src.as_str()));
                            None
                        } else {
                            Some(ItemRef::new(src, Kind::Show, sid))
                        }
                    }
                    _ => None,
                };
                if let Some(item) = target {
                    let (_, keys) = crate::discover::item_keys(self, &item);
                    out.extend(keys);
                }
            }
        }

        if profile == ProfileId::DEFAULT {
            let mut st = self.conn.prepare_cached(
                "SELECT id, kind, tmdb, imdb, mkey, year, title FROM jellyfin_items WHERE played != 0",
            )?;
            let rows = st
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Option<i32>>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (id, kind_s, tmdb, imdb, mkey, year, title) in rows {
                let Some(kind) = Kind::parse(&kind_s) else {
                    continue;
                };
                let mk = if mkey.is_empty() && !title.is_empty() {
                    crate::text::match_key(&title)
                } else {
                    mkey
                };
                let item = ItemRef::jf(kind, id);
                let (_, keys) = crate::discover::keys_for_meta(
                    &item,
                    tmdb.as_deref(),
                    imdb.as_deref(),
                    &mk,
                    year,
                );
                out.extend(keys);
            }

            for cache_key in ["watched:movie", "watched:show"] {
                if let Some((_, data)) = self.trakt_get(cache_key)? {
                    if let Ok(cached) = serde_json::from_str::<HashSet<String>>(&data) {
                        out.extend(cached);
                    }
                }
            }
        }

        Ok(out)
    }

    /// Metadata needed to look up a Jellyfin movie or episode in Bazarr.
    pub fn bazarr_target(&self, item: &ItemRef) -> Result<Option<BazarrTarget>> {
        if item.source != Source::Jellyfin {
            return Ok(None);
        }
        match item.kind {
            Kind::Show => Ok(None),
            Kind::Movie => Ok(self
                .conn
                .prepare_cached(
                    "SELECT imdb, tmdb, title, year FROM jellyfin_items WHERE id=? AND kind='movie'",
                )?
                .query_row([&item.id], |r| {
                    Ok(BazarrTarget::Movie {
                        imdb: r.get(0)?,
                        tmdb: r.get(1)?,
                        title: r.get(2)?,
                        year: r.get(3)?,
                    })
                })
                .optional()?),
            Kind::Episode => {
                let Some((series_id, series_name, season, episode)) = self
                    .conn
                    .prepare_cached(
                        "SELECT series_id, series_name, season, episode FROM jellyfin_episodes WHERE id=?",
                    )?
                    .query_row([&item.id], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i32>(2)?,
                            r.get::<_, i32>(3)?,
                        ))
                    })
                    .optional()?
                else {
                    return Ok(None);
                };
                let parent = self
                    .conn
                    .prepare_cached("SELECT tvdb, imdb, title FROM jellyfin_items WHERE id=?")?
                    .query_row([&series_id], |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, Option<String>>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    })
                    .optional()?;
                let (tvdb, imdb, title) = parent.unwrap_or((None, None, series_name));
                Ok(Some(BazarrTarget::Episode {
                    tvdb,
                    imdb,
                    title,
                    season,
                    episode,
                }))
            }
        }
    }

    /// Metadata needed to look up subtitles on OpenSubtitles (and resolve IMDb via MDBList).
    pub fn subtitle_lookup(&self, item: &ItemRef) -> Result<Option<SubtitleLookup>> {
        if item.kind == Kind::Show {
            return Ok(None);
        }
        match (item.source, item.kind) {
            (Source::Jellyfin, Kind::Movie) => Ok(self
                .conn
                .prepare_cached(
                    "SELECT imdb, tmdb FROM jellyfin_items WHERE id=? AND kind='movie'",
                )?
                .query_row([&item.id], |r| {
                    Ok(SubtitleLookup {
                        imdb: r.get(0)?,
                        tmdb: r.get(1)?,
                        kind: Kind::Movie,
                        season: None,
                        episode: None,
                    })
                })
                .optional()?),
            (Source::Jellyfin, Kind::Episode) => {
                let Some((series_id, season, episode)) = self
                    .conn
                    .prepare_cached(
                        "SELECT series_id, season, episode FROM jellyfin_episodes WHERE id=?",
                    )?
                    .query_row([&item.id], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i32>(1)?,
                            r.get::<_, i32>(2)?,
                        ))
                    })
                    .optional()?
                else {
                    return Ok(None);
                };
                let (imdb, tmdb) = self
                    .conn
                    .prepare_cached("SELECT imdb, tmdb FROM jellyfin_items WHERE id=?")?
                    .query_row([&series_id], |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, Option<String>>(1)?,
                        ))
                    })
                    .optional()?
                    .unwrap_or((None, None));
                Ok(Some(SubtitleLookup {
                    imdb,
                    tmdb,
                    kind: Kind::Episode,
                    season: Some(season),
                    episode: Some(episode),
                }))
            }
            (Source::Trex, Kind::Movie) => {
                let Some(m) = self.trex_movie(&item.id)? else {
                    return Ok(None);
                };
                let info = self
                    .trex_details("movie", &item.id)?
                    .map(|(_, v)| v)
                    .unwrap_or(Value::Null);
                let tmdb = clean_id(m.tmdb).or_else(|| clean_id(Some(str_of(&info, "tmdb_id"))));
                let imdb = match imdb_from_details(&info) {
                    Some(id) => Some(id),
                    None => self.imdb_from_mdblist(Kind::Movie, tmdb.as_deref())?,
                };
                Ok(Some(SubtitleLookup {
                    imdb,
                    tmdb,
                    kind: Kind::Movie,
                    season: None,
                    episode: None,
                }))
            }
            (Source::Trex, Kind::Episode) => {
                let Some(e) = self.trex_episode(&item.id)? else {
                    return Ok(None);
                };
                let series_id = e.series_id.to_string();
                let show = self.trex_show(&series_id)?;
                let tmdb = show.and_then(|s| clean_id(s.tmdb));
                let info = self
                    .trex_details("show", &series_id)?
                    .map(|(_, v)| v)
                    .unwrap_or(Value::Null);
                let imdb = match imdb_from_details(&info) {
                    Some(id) => Some(id),
                    None => self.imdb_from_mdblist(Kind::Show, tmdb.as_deref())?,
                };
                Ok(Some(SubtitleLookup {
                    imdb,
                    tmdb,
                    kind: Kind::Episode,
                    season: Some(e.season),
                    episode: Some(e.episode),
                }))
            }
            (_, Kind::Show) => Ok(None),
        }
    }

    fn imdb_from_mdblist(&self, kind: Kind, tmdb: Option<&str>) -> Result<Option<String>> {
        let Some(t) = tmdb.filter(|t| !t.is_empty() && *t != "0") else {
            return Ok(None);
        };
        let k = if kind == Kind::Movie { "movie" } else { "show" };
        let Some((_, status, data)) = self.mdblist_get(&format!("{k}:tmdb:{t}"))? else {
            return Ok(None);
        };
        if status != 200 {
            return Ok(None);
        }
        Ok(data
            .as_deref()
            .and_then(|d| serde_json::from_str::<Value>(d).ok())
            .and_then(|v| {
                v.get("ids")
                    .and_then(|i| i.get("imdb"))
                    .and_then(Value::as_str)
                    .filter(|s| s.starts_with("tt"))
                    .map(str::to_string)
            }))
    }
}

/// Identifiers needed to search OpenSubtitles (or resolve IMDb via MDBList) for an item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubtitleLookup {
    pub imdb: Option<String>,
    pub tmdb: Option<String>,
    pub kind: Kind,
    pub season: Option<i32>,
    pub episode: Option<i32>,
}

fn clean_id(v: Option<String>) -> Option<String> {
    v.filter(|s| !s.is_empty() && s != "0")
}

fn imdb_from_details(v: &Value) -> Option<String> {
    Some(str_of(v, "imdb_id"))
        .filter(|s| s.starts_with("tt"))
        .or_else(|| {
            v.get("info")
                .map(|sub| str_of(sub, "imdb_id"))
                .filter(|s| s.starts_with("tt"))
        })
}

fn trakt_wants(d: &Details) -> (bool, bool) {
    if d.item.kind == Kind::Episode {
        return (false, false);
    }
    (
        !d.cast.iter().any(|p| !p.image.is_empty()),
        d.logo.is_empty(),
    )
}

/// Cast from a provider info object: `cast` / `actors` (comma separated) and `director`.
fn trex_cast(info: &Value) -> Vec<Person> {
    let mut out = Vec::new();
    let cast = {
        let c = str_of(info, "cast");
        if c.is_empty() {
            str_of(info, "actors")
        } else {
            c
        }
    };
    for name in cast
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .take(20)
    {
        out.push(Person {
            name: name.into(),
            role: String::new(),
            image: String::new(),
        });
    }
    for name in str_of(info, "director")
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .take(3)
    {
        out.push(Person {
            name: name.into(),
            role: "Director".into(),
            image: String::new(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(id: &str, s: i32, e: i32, played: bool, pos: i64, lp: i64) -> JfEp {
        JfEp {
            id: id.into(),
            series_id: "s".into(),
            series_name: String::new(),
            season: s,
            episode: e,
            title: String::new(),
            overview: String::new(),
            runtime_secs: 1000,
            played,
            position_secs: pos,
            last_played: lp,
            thumb: String::new(),
            fileinfo: String::new(),
        }
    }

    #[test]
    fn pick_next_rules() {
        // resume point wins
        let eps = vec![
            ep("a", 1, 1, true, 0, 5),
            ep("b", 1, 2, false, 100, 6),
            ep("c", 1, 3, false, 0, 0),
        ];
        assert_eq!(pick_next(&eps).unwrap().id, "b");
        // first unwatched after the most recently played watched one
        let eps = vec![
            ep("a", 1, 1, true, 0, 9),
            ep("b", 1, 2, false, 0, 0),
            ep("c", 1, 3, true, 0, 2),
            ep("d", 1, 4, false, 0, 0),
        ];
        assert_eq!(pick_next(&eps).unwrap().id, "b");
        // specials skipped, all watched -> none
        let eps = vec![ep("x", 0, 1, false, 0, 0), ep("a", 1, 1, true, 0, 1)];
        assert!(pick_next(&eps).is_none());
        // nothing watched -> first
        let eps = vec![ep("b", 1, 2, false, 0, 0), ep("a", 1, 1, false, 0, 0)];
        assert_eq!(pick_next(&eps).unwrap().id, "a");
    }

    #[test]
    fn jellyfin_continue_rule_per_show() {
        use crate::store::write::{JellyfinEpisodeRow, JellyfinItemRow};
        let mut s = Store::open_in_memory().unwrap();
        let show = |id: &str, title: &str| JellyfinItemRow {
            id: id.into(),
            kind: "show".into(),
            title: title.into(),
            sort_name: title.into(),
            ..Default::default()
        };
        let ep = |id: &str, sid: &str, season: i32, e: i32| JellyfinEpisodeRow {
            id: id.into(),
            series_id: sid.into(),
            series_name: if sid == "A" { "Alpha" } else { "Beta" }.into(),
            season,
            episode: e,
            runtime_secs: 1000,
            ..Default::default()
        };
        s.replace_jellyfin_library(
            &[show("A", "Alpha"), show("B", "Beta")],
            &[
                ep("a1", "A", 1, 1),
                ep("a2", "A", 1, 2),
                ep("a3", "A", 1, 3),
                ep("a4", "A", 2, 1),
                ep("b1", "B", 1, 1),
                ep("b2", "B", 1, 2),
            ],
        )
        .unwrap();
        let p = ProfileId::DEFAULT;
        let set = |s: &mut Store, id: &str, pos: i64, finished: bool, updated: i64| {
            let r = ItemRef::jf(Kind::Episode, id);
            if finished {
                s.mark_watched(p, &r, true).unwrap();
            } else {
                s.record_progress(p, &r, pos, 1000).unwrap();
            }
            s.conn
                .execute(
                    "UPDATE watch_history SET updated=? WHERE id=?",
                    params![updated, id],
                )
                .unwrap();
        };
        let cw = |s: &Store| -> Vec<(String, String, String)> {
            s.continue_watching(p)
                .unwrap()
                .into_iter()
                .map(|c| (c.item.id, c.title, c.sub))
                .collect()
        };
        // Alpha: S1E3 already finished (watched out of order), then S1E1 finished most
        // recently → the next one not finished is S1E2. An older in-progress S1E2 row shows
        // its progress on the card.
        set(&mut s, "a3", 0, true, 10);
        set(&mut s, "a2", 300, false, 20);
        set(&mut s, "a1", 0, true, 30);
        // Beta: most recent record in progress → that episode.
        set(&mut s, "b1", 400, false, 25);
        let got = cw(&s);
        assert_eq!(
            got,
            vec![
                ("a2".into(), "Alpha".into(), "S1 · E2".into()),
                ("b1".into(), "Beta".into(), "S1 · E1".into()),
            ]
        );
        assert!((s.continue_watching(p).unwrap()[0].progress - 0.3).abs() < 1e-6);
        // Finishing S1E2 skips the finished S1E3 and rolls over into season 2.
        set(&mut s, "a2", 0, true, 40);
        assert_eq!(cw(&s)[0], ("a4".into(), "Alpha".into(), "S2 · E1".into()));
        // Nothing left after the last episode: the show drops out.
        set(&mut s, "a4", 0, true, 50);
        set(&mut s, "b2", 0, true, 60);
        assert!(cw(&s).is_empty(), "{:?}", cw(&s));
        // A newer in-progress record of an earlier episode brings the show back at it.
        set(&mut s, "b1", 500, false, 70);
        s.mark_watched(p, &ItemRef::jf(Kind::Episode, "b1"), false)
            .unwrap();
        s.conn
            .execute("UPDATE watch_history SET updated=70 WHERE id='b1'", [])
            .unwrap();
        assert_eq!(cw(&s), vec![("b1".into(), "Beta".into(), "S1 · E1".into())]);
    }

    #[test]
    fn captions() {
        assert_eq!(left(600, 6000), "1h 30m left");
        assert_eq!(left(0, 0), "");
        assert_eq!(se(1, 7), "S1 · E7");
    }
}
