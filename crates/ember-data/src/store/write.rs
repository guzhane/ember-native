//! Bulk writes used by the sync engine. Each call is one transaction, so the UI sees either
//! the old or the new data, never a half-written mix.

use super::{now, Result, Store};
use crate::model::{ItemRef, ProfileId};
use rusqlite::{params, OptionalExtension};
use std::collections::{HashMap, HashSet};

/// One Trex movie as indexed (see [`crate::catalogue`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrexMovieRow {
    pub stream_id: i64,
    pub title: String,
    pub norm: String,
    pub mkey: String,
    pub year: Option<i32>,
    pub tmdb: Option<String>,
    pub rating: Option<f64>,
    pub icon: String,
    pub added: i64,
    pub ext: String,
    pub name: String,
    /// 0 normal, 1 4K copy, 2 CAM.
    pub pref: i64,
    pub categories: Vec<String>,
}

/// One Trex series as indexed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrexSeriesRow {
    pub series_id: i64,
    pub title: String,
    pub norm: String,
    pub mkey: String,
    pub year: Option<i32>,
    pub tmdb: Option<String>,
    pub genre: String,
    pub plot: String,
    pub cover: String,
    pub backdrop: String,
    pub rating: Option<f64>,
    pub last_modified: i64,
    pub name: String,
    pub pref: i64,
    pub categories: Vec<String>,
}

/// A whole catalogue, fetched before anything is written.
#[derive(Clone, Debug, Default)]
pub struct TrexCatalogue {
    /// `(kind "movie"|"show", id, display name, raw name)`.
    pub categories: Vec<(String, String, String, String)>,
    pub movies: Vec<TrexMovieRow>,
    pub series: Vec<TrexSeriesRow>,
}

/// An episode from `get_series_info`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrexEpisodeRow {
    pub id: String,
    pub season: i32,
    pub episode: i32,
    pub title: String,
    pub plot: String,
    pub thumb: String,
    pub duration_secs: i64,
    pub ext: String,
    pub fileinfo: String,
}

/// A Jellyfin movie or series.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JellyfinItemRow {
    pub id: String,
    /// `movie` or `show`.
    pub kind: String,
    pub title: String,
    pub sort_name: String,
    pub year: Option<i32>,
    pub imdb: Option<String>,
    pub tmdb: Option<String>,
    pub tvdb: Option<String>,
    pub overview: String,
    pub genres: String,
    pub runtime_secs: i64,
    pub played: bool,
    pub position_secs: i64,
    pub last_played: i64,
    pub date_added: i64,
    pub unplayed: i64,
    pub season_count: i64,
    pub rating: Option<f64>,
    pub poster: String,
    pub backdrop: String,
    pub logo: String,
    pub fileinfo: String,
    /// JSON array of `{name, role, image}`.
    pub people: String,
}

/// A Jellyfin episode.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JellyfinEpisodeRow {
    pub id: String,
    pub series_id: String,
    pub series_name: String,
    pub season: i32,
    pub episode: i32,
    pub title: String,
    pub overview: String,
    pub runtime_secs: i64,
    pub played: bool,
    pub position_secs: i64,
    pub last_played: i64,
    pub thumb: String,
    pub fileinfo: String,
}

/// A live group and its channels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LiveChannelRow {
    pub stream_id: i64,
    pub name: String,
    pub num: i64,
    pub icon: String,
    pub group_id: String,
    pub epg_id: String,
}

/// Lets a waiting writer (the UI) in between catalogue chunks.
fn yield_lock() {
    std::thread::sleep(std::time::Duration::from_millis(3));
}

/// Titles per catalogue transaction (see [`Store::replace_trex_catalogue`]).
pub const CATALOGUE_CHUNK: usize = 250;

/// Ids of the best copy per dedupe key: lowest pref, then newest, then highest id.
fn canon_ids(
    rows: impl Iterator<Item = (String, i64, i64, i64)>,
) -> std::collections::HashSet<i64> {
    let mut best: std::collections::HashMap<String, (i64, i64, i64)> =
        std::collections::HashMap::new();
    for (key, pref, added, id) in rows {
        let cand = (pref, -added, -id);
        let e = best.entry(key).or_insert(cand);
        if cand < *e {
            *e = cand;
        }
    }
    best.values().map(|(_, _, id)| -id).collect()
}

fn dedupe_key(tmdb: &Option<String>, norm: &str, year: Option<i32>) -> String {
    match tmdb {
        Some(t) => format!("t:{t}"),
        None => format!(
            "n:{norm}|{}",
            year.map(|y| y.to_string()).unwrap_or_default()
        ),
    }
}

impl Store {
    /// Current `(movies, series)` counts, for the catalogue sanity check.
    pub fn trex_counts(&self) -> Result<(i64, i64)> {
        let m = self
            .conn
            .query_row(&self.g("SELECT COUNT(*) FROM trex_movies")?, [], |r| {
                r.get(0)
            })?;
        let s = self
            .conn
            .query_row(&self.g("SELECT COUNT(*) FROM trex_series")?, [], |r| {
                r.get(0)
            })?;
        Ok((m, s))
    }

    /// Replaces the whole Trex catalogue. The caller decides beforehand whether it is sane.
    ///
    /// The new catalogue goes into the inactive generation of the catalogue tables in short
    /// transactions of [`CATALOGUE_CHUNK`] titles (each well under 100 ms on the Pi), and one
    /// tiny transaction then makes it live. A one-shot replace held the write lock for ~6 s
    /// on the Pi's SD card, stalling the UI's own small writes; this way they wait at most one
    /// chunk, and readers always see one complete catalogue. An interrupted fill leaves the
    /// live catalogue untouched; the next run clears the partial generation.
    pub fn replace_trex_catalogue(&mut self, cat: &TrexCatalogue) -> Result<()> {
        let r = self.fill_and_flip(cat);
        let _ = self.checkpoint();
        r
    }

    fn fill_and_flip(&mut self, cat: &TrexCatalogue) -> Result<()> {
        let live = self.trex_gen()?;
        let next = if live == "a" { "b" } else { "a" };
        let n = |sql: &str| super::schema::gen_names(sql, next);

        // 1. Empty the inactive generation, a chunk at a time.
        for t in ["trex_movies", "trex_series"] {
            let del = n(&format!(
                "DELETE FROM {t} WHERE rowid IN (SELECT rowid FROM {t} LIMIT 2000)"
            ));
            while self.conn.execute(&del, [])? > 0 {
                yield_lock();
            }
        }
        for t in ["trex_movie_cat", "trex_series_cat"] {
            // WITHOUT ROWID tables: delete a few categories at a time.
            let del = n(&format!(
                "DELETE FROM {t} WHERE cat_id IN (SELECT DISTINCT cat_id FROM {t} LIMIT 8)"
            ));
            while self.conn.execute(&del, [])? > 0 {
                yield_lock();
            }
        }
        self.conn
            .execute_batch(&n("DELETE FROM trex_categories;"))?;

        // 2. Fill it. The best copy of each title (lowest pref, then newest) is marked canon.
        let movie_canon = canon_ids(cat.movies.iter().map(|r| {
            (
                dedupe_key(&r.tmdb, &r.norm, r.year),
                r.pref,
                r.added,
                r.stream_id,
            )
        }));
        let series_canon = canon_ids(cat.series.iter().map(|r| {
            (
                dedupe_key(&r.tmdb, &r.norm, r.year),
                r.pref,
                r.last_modified,
                r.series_id,
            )
        }));
        {
            let tx = self.conn.transaction()?;
            let mut c = tx.prepare(&n(
                "INSERT OR REPLACE INTO trex_categories(kind, id, name, raw) VALUES(?,?,?,?)",
            ))?;
            for (kind, id, name, raw) in &cat.categories {
                c.execute(params![kind, id, name, raw])?;
            }
            drop(c);
            tx.commit()?;
        }
        for chunk in cat.movies.chunks(CATALOGUE_CHUNK) {
            let tx = self.conn.transaction()?;
            {
                let mut m = tx.prepare_cached(&n(
                    "INSERT OR IGNORE INTO trex_movies(stream_id, title, norm, mkey, year, tmdb, rating, icon, added, ext, name, pref, dkey, canon)
                     VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                ))?;
                let mut mc = tx.prepare_cached(&n(
                    "INSERT OR IGNORE INTO trex_movie_cat(cat_id, stream_id) VALUES(?,?)",
                ))?;
                for r in chunk {
                    m.execute(params![
                        r.stream_id,
                        r.title,
                        r.norm,
                        r.mkey,
                        r.year,
                        r.tmdb,
                        r.rating,
                        r.icon,
                        r.added,
                        r.ext,
                        r.name,
                        r.pref,
                        dedupe_key(&r.tmdb, &r.norm, r.year),
                        movie_canon.contains(&r.stream_id)
                    ])?;
                    for c in &r.categories {
                        mc.execute(params![c, r.stream_id])?;
                    }
                }
            }
            tx.commit()?;
            yield_lock();
        }
        for chunk in cat.series.chunks(CATALOGUE_CHUNK) {
            let tx = self.conn.transaction()?;
            {
                let mut s = tx.prepare_cached(&n(
                    "INSERT OR IGNORE INTO trex_series(series_id, title, norm, mkey, year, tmdb, genre, plot, cover, backdrop, rating,
                     last_modified, name, pref, dkey, canon) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                ))?;
                let mut sc = tx.prepare_cached(&n(
                    "INSERT OR IGNORE INTO trex_series_cat(cat_id, series_id) VALUES(?,?)",
                ))?;
                for r in chunk {
                    s.execute(params![
                        r.series_id,
                        r.title,
                        r.norm,
                        r.mkey,
                        r.year,
                        r.tmdb,
                        r.genre,
                        r.plot,
                        r.cover,
                        r.backdrop,
                        r.rating,
                        r.last_modified,
                        r.name,
                        r.pref,
                        dedupe_key(&r.tmdb, &r.norm, r.year),
                        series_canon.contains(&r.series_id)
                    ])?;
                    for c in &r.categories {
                        sc.execute(params![c, r.series_id])?;
                    }
                }
            }
            tx.commit()?;
            yield_lock();
        }
        // Planner statistics, per table (each a short lock), only when this generation has
        // none yet: the catalogue's shape barely changes between syncs.
        for t in [
            "trex_movies",
            "trex_series",
            "trex_movie_cat",
            "trex_series_cat",
        ] {
            let t = n(t);
            let has: bool = self
                .conn
                .query_row(
                    "SELECT 1 FROM sqlite_master WHERE name='sqlite_stat1'",
                    [],
                    |_| Ok(()),
                )
                .optional()?
                .is_some()
                && self
                    .conn
                    .query_row(
                        "SELECT 1 FROM sqlite_stat1 WHERE tbl=? LIMIT 1",
                        [&t],
                        |_| Ok(()),
                    )
                    .optional()?
                    .is_some();
            if !has {
                self.conn.execute_batch(&format!("ANALYZE {t}"))?;
            }
        }

        // 3. Make it live.
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES(?, ?)",
            params![n("trex_movies_canon"), movie_canon.len().to_string()],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES(?, ?)",
            params![n("trex_series_canon"), series_canon.len().to_string()],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES('trex_gen', ?)",
            [next],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES('trex_built', ?)",
            [now().to_string()],
        )?;
        tx.commit()?;
        // Statements cached against the old generation's tables stay valid; nothing to flush.
        Ok(())
    }

    /// Stores a `get_vod_info` / `get_series_info` info object (and a series' episodes).
    pub fn put_trex_details(
        &mut self,
        kind: &str,
        id: &str,
        data: &serde_json::Value,
        episodes: Option<&[TrexEpisodeRow]>,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO trex_details_cache(kind, id, fetched, data) VALUES(?,?,?,?)",
            params![kind, id, now(), data.to_string()],
        )?;
        if let Some(eps) = episodes {
            let sid: i64 = id.parse().unwrap_or(0);
            tx.execute("DELETE FROM trex_episodes WHERE series_id=?", [sid])?;
            let mut ins = tx.prepare(
                "INSERT OR IGNORE INTO trex_episodes(id, series_id, season, episode, title, plot, thumb, duration_secs, ext, fileinfo)
                 VALUES(?,?,?,?,?,?,?,?,?,?)",
            )?;
            for e in eps {
                ins.execute(params![
                    e.id,
                    sid,
                    e.season,
                    e.episode,
                    e.title,
                    e.plot,
                    e.thumb,
                    e.duration_secs,
                    e.ext,
                    e.fileinfo
                ])?;
            }
        }
        tx.commit()
    }

    /// `(fetched, data)` of a cached details object.
    pub fn trex_details(&self, kind: &str, id: &str) -> Result<Option<(i64, serde_json::Value)>> {
        let row: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT fetched, data FROM trex_details_cache WHERE kind=? AND id=?",
                [kind, id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.and_then(|(f, d)| serde_json::from_str(&d).ok().map(|v| (f, v))))
    }

    /// Full Jellyfin library refresh: replaces every item and episode.
    pub fn replace_jellyfin_library(
        &mut self,
        items: &[JellyfinItemRow],
        episodes: &[JellyfinEpisodeRow],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute_batch("DELETE FROM jellyfin_items; DELETE FROM jellyfin_episodes;")?;
        insert_jf_items(&tx, items)?;
        insert_jf_episodes(&tx, episodes)?;
        tx.commit()
    }

    /// Incremental Jellyfin refresh (Continue Watching, after playback).
    pub fn upsert_jellyfin(
        &mut self,
        items: &[JellyfinItemRow],
        episodes: &[JellyfinEpisodeRow],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        insert_jf_items(&tx, items)?;
        insert_jf_episodes(&tx, episodes)?;
        tx.commit()
    }

    /// Replaces Jellyfin's Continue Watching list: `(item id, "movie"|"episode", last played)`.
    pub fn set_jellyfin_continue(&mut self, rows: &[(String, String, i64)]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM jellyfin_continue", [])?;
        {
            let mut ins = tx.prepare("INSERT OR REPLACE INTO jellyfin_continue(item_id, kind, last_played) VALUES(?,?,?)")?;
            for (id, kind, lp) in rows {
                ins.execute(params![id, kind, lp])?;
            }
        }
        tx.commit()
    }

    /// Replaces Live TV groups and channels (`groups`: `(id, name)` in display order).
    pub fn replace_live(
        &mut self,
        groups: &[(String, String)],
        channels: &[LiveChannelRow],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute_batch("DELETE FROM live_groups; DELETE FROM live_channels;")?;
        {
            let mut g =
                tx.prepare("INSERT OR REPLACE INTO live_groups(id, name, sort) VALUES(?,?,?)")?;
            for (i, (id, name)) in groups.iter().enumerate() {
                g.execute(params![id, name, i as i64])?;
            }
            let mut c = tx.prepare(
                "INSERT OR IGNORE INTO live_channels(stream_id, name, num, icon, group_id, epg_id, ckey, sort) VALUES(?,?,?,?,?,?,?,?)",
            )?;
            for (i, ch) in channels.iter().enumerate() {
                c.execute(params![
                    ch.stream_id,
                    ch.name,
                    ch.num,
                    ch.icon,
                    ch.group_id,
                    ch.epg_id,
                    crate::text::channel_key(&ch.name),
                    i as i64
                ])?;
            }
            // Tells readers' in-memory guide maps (store/epg.rs) to rebuild.
            tx.execute(
                "INSERT INTO meta(key, value) VALUES('live_gen', '1')
                 ON CONFLICT(key) DO UPDATE SET value = CAST(value AS INTEGER) + 1",
                [],
            )?;
        }
        tx.commit()
    }

    /// Resolves favourite channel names (config `live.favourites`) to stream ids and stores
    /// them in order. Matching, first hit wins: the exact provider name (`TR| TRT SPOR HD`;
    /// case and whitespace, incl. no-break spaces, normalised), then the name without its
    /// country prefix (`TRT SPOR HD`, first in provider order), then the loose channel key
    /// (quality tags ignored). Unmatched names are returned.
    pub fn set_live_favourites_by_name(&mut self, names: &[String]) -> Result<Vec<String>> {
        use std::collections::HashMap;
        let squash = |s: &str| {
            s.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_uppercase()
        };
        let strip = |s: &str| {
            let t = s.trim_start();
            match t.find(['|', ':']) {
                Some(i)
                    if (2..=3).contains(&i) && t[..i].chars().all(|c| c.is_ascii_alphabetic()) =>
                {
                    t[i + 1..].to_string()
                }
                _ => t.to_string(),
            }
        };
        let (mut exact, mut bare, mut loose): (
            HashMap<String, i64>,
            HashMap<String, i64>,
            HashMap<String, i64>,
        ) = Default::default();
        {
            let mut st = self
                .conn
                .prepare("SELECT stream_id, name, ckey FROM live_channels ORDER BY sort")?;
            let mut rows = st.query([])?;
            while let Some(r) = rows.next()? {
                let (id, name, ckey): (i64, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
                exact.entry(squash(&name)).or_insert(id);
                bare.entry(squash(&strip(&name))).or_insert(id);
                loose.entry(ckey).or_insert(id);
            }
        }
        let mut ids = Vec::new();
        let mut missing = Vec::new();
        for n in names {
            let id = exact
                .get(&squash(n))
                .or_else(|| bare.get(&squash(&strip(n))))
                .or_else(|| loose.get(&crate::text::channel_key(n)));
            match id {
                Some(id) if !ids.contains(id) => ids.push(*id),
                Some(_) => {}
                None => missing.push(n.clone()),
            }
        }
        self.set_live_favourites(&ids)?;
        Ok(missing)
    }

    /// Stores favourite channels in row order.
    pub fn set_live_favourites(&mut self, stream_ids: &[i64]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM live_favourites", [])?;
        {
            let mut ins =
                tx.prepare("INSERT OR IGNORE INTO live_favourites(stream_id, pos) VALUES(?,?)")?;
            for (i, id) in stream_ids.iter().enumerate() {
                ins.execute(params![id, i as i64])?;
            }
        }
        tx.commit()
    }

    /// Replaces a computed row (`spotlight`, `trex_movie_new`, …).
    pub fn set_home_row(&mut self, row: &str, items: &[ItemRef]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM home_rows WHERE row=?", [row])?;
        {
            let mut ins =
                tx.prepare("INSERT INTO home_rows(row, pos, source, kind, id) VALUES(?,?,?,?,?)")?;
            for (i, it) in items.iter().enumerate() {
                ins.execute(params![
                    row,
                    i as i64,
                    it.source.as_str(),
                    it.kind.as_str(),
                    it.id
                ])?;
            }
        }
        tx.commit()
    }

    /// A computed row's items in order.
    pub fn home_row(&self, row: &str) -> Result<Vec<ItemRef>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT source, kind, id FROM home_rows WHERE row=? ORDER BY pos")?;
        let rows = st.query_map([row], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (s, k, id) = r?;
            if let (Some(s), Some(k)) = (
                crate::model::Source::parse(&s),
                crate::model::Kind::parse(&k),
            ) {
                out.push(ItemRef::new(s, k, id));
            }
        }
        Ok(out)
    }

    /// Records displayed title keys for `day`, `profile` (`0` = shared), and `bucket`.
    pub fn record_impressions(
        &mut self,
        day: i64,
        profile: i64,
        bucket: &str,
        tkeys: &[String],
    ) -> Result<()> {
        if tkeys.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        {
            let mut ins = tx.prepare_cached(
                "INSERT OR IGNORE INTO home_impressions(day, profile, bucket, tkey) VALUES(?,?,?,?)",
            )?;
            for tkey in tkeys {
                ins.execute(params![day, profile, bucket, tkey])?;
            }
        }
        tx.commit()
    }

    /// Most recent impression day (`MAX(day)`) per `tkey` across `profiles` and `buckets`
    /// where `min_day <= day < before_day`.
    pub fn last_impression_days(
        &self,
        profiles: &[i64],
        buckets: &[&str],
        min_day: i64,
        before_day: i64,
    ) -> Result<HashMap<String, i64>> {
        if profiles.is_empty() || buckets.is_empty() || min_day >= before_day {
            return Ok(HashMap::new());
        }
        let p_marks = vec!["?"; profiles.len()].join(",");
        let b_marks = vec!["?"; buckets.len()].join(",");
        let sql = format!(
            "SELECT tkey, MAX(day) FROM home_impressions
             WHERE profile IN ({p_marks}) AND bucket IN ({b_marks})
               AND day >= ? AND day < ?
             GROUP BY tkey"
        );
        let mut args: Vec<rusqlite::types::Value> =
            Vec::with_capacity(profiles.len() + buckets.len() + 2);
        for &p in profiles {
            args.push(rusqlite::types::Value::Integer(p));
        }
        for &b in buckets {
            args.push(rusqlite::types::Value::Text(b.to_string()));
        }
        args.push(rusqlite::types::Value::Integer(min_day));
        args.push(rusqlite::types::Value::Integer(before_day));

        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map(rusqlite::params_from_iter(args), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        let mut out = HashMap::new();
        for r in rows {
            let (k, d) = r?;
            out.insert(k, d);
        }
        Ok(out)
    }

    /// Records the chosen daily theme for `day`.
    pub fn record_theme(&self, day: i64, theme_id: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO theme_history(day, theme_id) VALUES(?,?)",
            params![day, theme_id],
        )?;
        Ok(())
    }

    /// Theme ids recorded in `min_day <= day < before_day`.
    pub fn recent_themes(&self, min_day: i64, before_day: i64) -> Result<HashSet<String>> {
        if min_day >= before_day {
            return Ok(HashSet::new());
        }
        let mut st = self
            .conn
            .prepare_cached("SELECT theme_id FROM theme_history WHERE day >= ?1 AND day < ?2")?;
        let rows = st.query_map(params![min_day, before_day], |r| r.get::<_, String>(0))?;
        rows.collect()
    }

    /// Replaces a per-profile computed home row.
    pub fn set_profile_home_row(
        &mut self,
        profile: ProfileId,
        row: &str,
        items: &[ItemRef],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM profile_home_rows WHERE profile=? AND row=?",
            params![profile.0, row],
        )?;
        {
            let mut ins = tx.prepare(
                "INSERT INTO profile_home_rows(profile, row, pos, source, kind, id) VALUES(?,?,?,?,?,?)",
            )?;
            for (i, it) in items.iter().enumerate() {
                ins.execute(params![
                    profile.0,
                    row,
                    i as i64,
                    it.source.as_str(),
                    it.kind.as_str(),
                    it.id
                ])?;
            }
        }
        tx.commit()
    }

    /// A per-profile computed home row's items in order.
    pub fn profile_home_row(&self, profile: ProfileId, row: &str) -> Result<Vec<ItemRef>> {
        let mut st = self.conn.prepare_cached(
            "SELECT source, kind, id FROM profile_home_rows WHERE profile=? AND row=? ORDER BY pos",
        )?;
        let rows = st.query_map(params![profile.0, row], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (s, k, id) = r?;
            if let (Some(s), Some(k)) = (
                crate::model::Source::parse(&s),
                crate::model::Kind::parse(&k),
            ) {
                out.push(ItemRef::new(s, k, id));
            }
        }
        Ok(out)
    }

    /// MDBList cache entry: `(fetched, status, data)`.
    pub fn mdblist_get(&self, key: &str) -> Result<Option<(i64, i64, Option<String>)>> {
        self.conn
            .query_row(
                "SELECT fetched, status, data FROM mdblist_cache WHERE k=?",
                [key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
    }

    pub fn mdblist_put(&self, key: &str, status: i64, data: Option<&str>) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO mdblist_cache(k, fetched, status, data) VALUES(?,?,?,?)",
            params![key, now(), status, data],
        )?;
        Ok(())
    }

    /// Counts one MDBList request against `day`'s budget; returns the new count.
    pub fn mdblist_use(&self, day: &str) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO mdblist_usage(day, n) VALUES(?, 1) ON CONFLICT(day) DO UPDATE SET n = n + 1",
            [day],
        )?;
        self.conn
            .query_row("SELECT n FROM mdblist_usage WHERE day=?", [day], |r| {
                r.get(0)
            })
    }

    pub fn mdblist_used(&self, day: &str) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT n FROM mdblist_usage WHERE day=?", [day], |r| {
                r.get(0)
            })
            .optional()?
            .unwrap_or(0))
    }

    /// Trakt cache entry: `(fetched, json)`.
    pub fn trakt_get(&self, key: &str) -> Result<Option<(i64, String)>> {
        self.conn
            .query_row(
                "SELECT fetched, data FROM trakt_cache WHERE k=?",
                [key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
    }

    pub fn trakt_put(&self, key: &str, data: &str) -> Result<()> {
        self.trakt_put_at(key, data, now())
    }

    /// [`Store::trakt_put`] with an explicit fetch time (a back-dated one retries sooner).
    pub fn trakt_put_at(&self, key: &str, data: &str, fetched: i64) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO trakt_cache(k, fetched, data) VALUES(?,?,?)",
            params![key, fetched, data],
        )?;
        Ok(())
    }
}

fn insert_jf_items(tx: &rusqlite::Transaction<'_>, items: &[JellyfinItemRow]) -> Result<()> {
    let mut ins = tx.prepare(
        "INSERT OR REPLACE INTO jellyfin_items(id, kind, title, sort_name, year, mkey, imdb, tmdb, tvdb, overview, genres,
         runtime_secs, played, position_secs, last_played, date_added, unplayed, season_count, rating, poster, backdrop,
         logo, fileinfo, people) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )?;
    for r in items {
        ins.execute(params![
            r.id,
            r.kind,
            r.title,
            r.sort_name,
            r.year,
            crate::text::match_key(&r.title),
            r.imdb,
            r.tmdb,
            r.tvdb,
            r.overview,
            r.genres,
            r.runtime_secs,
            r.played,
            r.position_secs,
            r.last_played,
            r.date_added,
            r.unplayed,
            r.season_count,
            r.rating,
            r.poster,
            r.backdrop,
            r.logo,
            r.fileinfo,
            if r.people.is_empty() {
                "[]"
            } else {
                r.people.as_str()
            }
        ])?;
    }
    Ok(())
}

fn insert_jf_episodes(tx: &rusqlite::Transaction<'_>, eps: &[JellyfinEpisodeRow]) -> Result<()> {
    let mut ins = tx.prepare(
        "INSERT OR REPLACE INTO jellyfin_episodes(id, series_id, series_name, season, episode, title, overview, runtime_secs,
         played, position_secs, last_played, thumb, fileinfo) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )?;
    for e in eps {
        ins.execute(params![
            e.id,
            e.series_id,
            e.series_name,
            e.season,
            e.episode,
            e.title,
            e.overview,
            e.runtime_secs,
            e.played,
            e.position_secs,
            e.last_played,
            e.thumb,
            e.fileinfo
        ])?;
    }
    Ok(())
}
