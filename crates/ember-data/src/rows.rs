//! Computed rows, ported from the nightly job (`ember_nightly.py`): Spotlight and Trex
//! New / Trending (Home's "Trending movies/shows", "New movies/shows"). Runs on the sync
//! thread; the UI only reads the resulting `home_rows`. ("Because you watched" was removed
//! from the Kodi setup on purpose and is not built here either.)

use crate::clients::jellyfin::Jellyfin;
use crate::clients::mdblist::{LookupIds, Mdblist};
use crate::clients::trakt::{Trakt, TraktTitle};
use crate::clients::xtream::Xtream;
use crate::discover;
use crate::model::{ItemRef, Kind, ProfileId, Source};
use crate::store::{Result, Store};
use crate::text::match_key;
use rusqlite::{params, OptionalExtension};
use std::collections::{HashMap, HashSet};

/// Cards per row: two whole rows of 8 at most.
pub const ROW_MAX: usize = 16;
pub const SPOT_N: usize = 5;
/// Buffered candidates stored per row before read-time per-profile filtering.
pub const SPOT_BUF: usize = 16;
pub const ROW_BUF: usize = 40;
/// Impression cooldown windows (days).
pub const SPOT_COOLDOWN_DAYS: i64 = 14;
pub const TREND_COOLDOWN_DAYS: i64 = 7;
pub const NEW_COOLDOWN_DAYS: i64 = 14;

/// Whole rows of 8, at most [`ROW_MAX`].
pub fn trim8<T>(mut v: Vec<T>) -> Vec<T> {
    let n = v.len().min(ROW_MAX);
    v.truncate(n - n % 8);
    v
}

/// The network clients that are configured.
pub struct Clients {
    pub http: reqwest::Client,
    pub jellyfin: Option<Jellyfin>,
    pub xtream: Option<Xtream>,
    pub trakt: Option<Trakt>,
    pub mdblist: Option<Mdblist>,
}

fn kind_str(kind: Kind) -> &'static str {
    if kind == Kind::Movie {
        "movie"
    } else {
        "show"
    }
}

/// Lookup ids for MDBList from the local tables.
pub fn lookup_ids(store: &Store, item: &ItemRef) -> Result<LookupIds> {
    let c = &store.conn;
    Ok(match (item.source, item.kind) {
        (Source::Jellyfin, _) => c
            .query_row(
                "SELECT imdb, tmdb, tvdb FROM jellyfin_items WHERE id=?",
                [&item.id],
                |r| {
                    Ok(LookupIds {
                        imdb: r.get(0)?,
                        tmdb: r.get(1)?,
                        tvdb: r.get(2)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default(),
        (Source::Trex, Kind::Movie) => {
            let tmdb: Option<String> = c
                .query_row(
                    &store.g("SELECT tmdb FROM trex_movies WHERE stream_id=?")?,
                    [item.id.parse::<i64>().unwrap_or(-1)],
                    |r| r.get(0),
                )
                .optional()?
                .flatten();
            let imdb = store
                .trex_details("movie", &item.id)?
                .and_then(|(_, v)| {
                    v.get("imdb_id")
                        .and_then(|x| x.as_str())
                        .map(str::to_string)
                })
                .filter(|s| s.starts_with("tt"));
            LookupIds {
                imdb,
                tmdb,
                tvdb: None,
            }
        }
        (Source::Trex, _) => LookupIds {
            tmdb: c
                .query_row(
                    &store.g("SELECT tmdb FROM trex_series WHERE series_id=?")?,
                    [item.id.parse::<i64>().unwrap_or(-1)],
                    |r| r.get(0),
                )
                .optional()?
                .flatten(),
            ..Default::default()
        },
    })
}

/// Jellyfin item matching a Trakt title (ids first, then title + year): `(id, watched)`.
pub fn find_jellyfin(store: &Store, kind: Kind, t: &TraktTitle) -> Result<Option<(String, bool)>> {
    let k = kind_str(kind);
    let c = &store.conn;
    let q = |col: &str, v: String| -> Result<Option<(String, bool)>> {
        c.query_row(
            &format!("SELECT id, played FROM jellyfin_items WHERE kind=? AND {col}=? LIMIT 1"),
            params![k, v],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
    };
    if let Some(i) = t.ids.imdb.clone().filter(|i| !i.is_empty()) {
        if let Some(m) = q("imdb", i)? {
            return Ok(Some(m));
        }
    }
    if let Some(i) = t.ids.tmdb {
        if let Some(m) = q("tmdb", i.to_string())? {
            return Ok(Some(m));
        }
    }
    if let Some(i) = t.ids.tvdb {
        if let Some(m) = q("tvdb", i.to_string())? {
            return Ok(Some(m));
        }
    }
    c.query_row(
        "SELECT id, played FROM jellyfin_items WHERE kind=? AND mkey=? AND year IS ? LIMIT 1",
        params![k, match_key(&t.title), t.year],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

/// Best Trex copy of a Trakt title (TMDb id, else title + year): `(id, pref)`.
pub fn find_trex(store: &Store, kind: Kind, t: &TraktTitle) -> Result<Option<(i64, i64)>> {
    let (tbl, id, order) = if kind == Kind::Movie {
        ("trex_movies", "stream_id", "pref, added DESC")
    } else {
        ("trex_series", "series_id", "pref, last_modified DESC")
    };
    let c = &store.conn;
    if let Some(tm) = t.ids.tmdb {
        let r = c
            .query_row(
                &store.g(&format!(
                    "SELECT {id}, pref FROM {tbl} WHERE tmdb=? ORDER BY {order} LIMIT 1"
                ))?,
                [tm.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if r.is_some() {
            return Ok(r);
        }
    }
    let Some(year) = t.year else { return Ok(None) };
    c.query_row(
        &store.g(&format!(
            "SELECT {id}, pref FROM {tbl} WHERE mkey=? AND year=? ORDER BY {order} LIMIT 1"
        ))?,
        params![match_key(&t.title), year],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

/// A Trakt title resolved to something playable here.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    pub item: ItemRef,
    pub pref: i64,
    pub played_default: bool,
}

/// Trakt titles → playable items, Jellyfin first (carrying `played_default`), else Trex; deduped.
pub fn resolve(store: &Store, kind: Kind, titles: &[TraktTitle]) -> Result<Vec<Resolved>> {
    let mut out: Vec<Resolved> = Vec::new();
    for t in titles {
        let r = match find_jellyfin(store, kind, t)? {
            Some((id, played)) => Resolved {
                item: ItemRef::jf(kind, id),
                pref: 0,
                played_default: played,
            },
            None => match find_trex(store, kind, t)? {
                Some((id, pref)) => Resolved {
                    item: ItemRef::trex(kind, id.to_string()),
                    pref,
                    played_default: false,
                },
                None => continue,
            },
        };
        if !out.iter().any(|o| o.item == r.item) {
            out.push(r);
        }
    }
    Ok(out)
}

fn trakt_dedupe_keys(t: &TraktTitle) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(i) = t.ids.imdb.as_deref().map(str::trim).filter(|i| !i.is_empty()) {
        keys.push(format!("imdb:{i}"));
    }
    if let Some(tm) = t.ids.tmdb.filter(|&id| id > 0) {
        keys.push(format!("tmdb:{tm}"));
    }
    if let Some(tr) = t.ids.trakt.filter(|&id| id > 0) {
        keys.push(format!("trakt:{tr}"));
    }
    if let Some(tv) = t.ids.tvdb.filter(|&id| id > 0) {
        keys.push(format!("tvdb:{tv}"));
    }
    if keys.is_empty() {
        let mk = match_key(&t.title);
        if !mk.is_empty() {
            keys.push(discover::canonical_tkey(None, &mk, t.year));
        }
    }
    keys
}

/// Blends Trakt `/trending` (leading) and `/watched/weekly` (trailing), removing duplicate titles.
pub fn blend_trakt(trending: &[TraktTitle], weekly: &[TraktTitle]) -> Vec<TraktTitle> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for t in trending.iter().chain(weekly.iter()) {
        let keys = trakt_dedupe_keys(t);
        if !keys.is_empty() && keys.iter().any(|k| seen.contains(k)) {
            continue;
        }
        seen.extend(keys);
        out.push(t.clone());
    }
    out
}

/// Partitions `items` into fresh items first (preserving order) followed by cooled-down
/// items sorted by oldest `MAX(day)` first (never returning empty when `items` is non-empty).
pub fn apply_cooldown<T, F>(
    items: Vec<T>,
    last_seen: &HashMap<String, i64>,
    mut key_fn: F,
) -> Vec<T>
where
    F: FnMut(&T) -> String,
{
    let mut fresh = Vec::with_capacity(items.len());
    let mut cooled: Vec<(i64, T)> = Vec::new();
    for item in items {
        let key = key_fn(&item);
        match last_seen.get(&key) {
            Some(&day) => cooled.push((day, item)),
            None => fresh.push(item),
        }
    }
    cooled.sort_by_key(|(day, _)| *day);
    fresh.extend(cooled.into_iter().map(|(_, item)| item));
    fresh
}

/// Fetches whatever an item's card / Info page needs and is not cached yet: Trex provider
/// details (7-day cache), Jellyfin episodes of a show, MDBList ratings. Failures are left for
/// the next run.
pub async fn ensure_details(store: &mut Store, clients: &Clients, item: &ItemRef) {
    match (item.source, item.kind) {
        (Source::Trex, Kind::Movie) => {
            if let Some(x) = &clients.xtream {
                let _ = x.vod_info_cached(store, &item.id).await;
            }
        }
        (Source::Trex, Kind::Show) => {
            if let Some(x) = &clients.xtream {
                let _ = x.series_info_cached(store, &item.id).await;
            }
        }
        (Source::Jellyfin, Kind::Show) => {
            if let Some(j) = &clients.jellyfin {
                if let Ok(eps) = j.episodes(&item.id, None).await {
                    let _ = store.upsert_jellyfin(&[], &eps);
                }
            }
        }
        _ => {}
    }
    if item.kind != Kind::Episode {
        if let Some(m) = &clients.mdblist {
            if let Ok(ids) = lookup_ids(store, item) {
                let _ = m.lookup(store, item.kind, &ids).await;
            }
        }
    }
}

fn has_poster(store: &Store, item: &ItemRef) -> bool {
    store
        .card(ProfileId::DEFAULT, item) // only the image is used
        .ok()
        .flatten()
        .is_some_and(|c| !c.image.is_empty())
}

/// Day number in local time (Spotlight rotation).
pub fn local_day(now: i64) -> i64 {
    (now + crate::sync::utc_offset(now)).div_euclid(86400)
}

#[derive(Clone)]
struct SpotCand {
    item: ItemRef,
    tkey: String,
    played_default: bool,
}

fn interleave_spot(
    trend: Vec<SpotCand>,
    fresh: Vec<SpotCand>,
    seen_tkeys: &mut HashSet<String>,
    seen_items: &mut HashSet<ItemRef>,
) -> Vec<SpotCand> {
    let mut out = Vec::new();
    let (mut ti, mut fi) = (trend.into_iter(), fresh.into_iter());
    loop {
        let t = ti.next();
        let f = fi.next();
        if t.is_none() && f.is_none() {
            break;
        }
        for c in [t, f].into_iter().flatten() {
            if seen_tkeys.insert(c.tkey.clone()) && seen_items.insert(c.item.clone()) {
                out.push(c);
            }
        }
    }
    out
}

/// Spotlight: Trakt's blended trending/weekly (movies and shows interleaved, CAM-only copies
/// dropped) alternating with Jellyfin additions, prioritized unwatched-by-default first,
/// deterministically shuffled daily, 14-day cooldown demotion, buffered up to [`SPOT_BUF`]
/// backdrop- and play-verified items.
pub async fn spotlight(
    store: &mut Store,
    clients: &Clients,
    movies: &[Resolved],
    shows: &[Resolved],
    day: i64,
) -> Vec<ItemRef> {
    let mut trend_unwatched = Vec::new();
    let mut trend_watched = Vec::new();
    let (mut mi, mut si) = (movies.iter(), shows.iter());
    loop {
        let (m, s) = (mi.next(), si.next());
        if m.is_none() && s.is_none() {
            break;
        }
        for r in [m, s].into_iter().flatten() {
            if r.item.source == Source::Trex && r.pref >= 2 {
                continue;
            }
            let (tkey, _) = discover::item_keys(store, &r.item);
            let cand = SpotCand {
                item: r.item.clone(),
                tkey,
                played_default: r.played_default,
            };
            if cand.played_default {
                trend_watched.push(cand);
            } else {
                trend_unwatched.push(cand);
            }
        }
    }

    let mut fresh_unwatched = Vec::new();
    let mut fresh_watched = Vec::new();
    for (item, played_default) in jellyfin_additions(store).unwrap_or_default() {
        let (tkey, _) = discover::item_keys(store, &item);
        let cand = SpotCand {
            item,
            tkey,
            played_default,
        };
        if cand.played_default {
            fresh_watched.push(cand);
        } else {
            fresh_unwatched.push(cand);
        }
    }

    trend_unwatched.sort_by_key(|c| discover::day_hash(day, 0x5350_4F54_0001, &c.tkey));
    fresh_unwatched.sort_by_key(|c| discover::day_hash(day, 0x5350_4F54_0002, &c.tkey));
    trend_watched.sort_by_key(|c| discover::day_hash(day, 0x5350_4F54_0003, &c.tkey));
    fresh_watched.sort_by_key(|c| discover::day_hash(day, 0x5350_4F54_0004, &c.tkey));

    let mut seen_tkeys = HashSet::new();
    let mut seen_items = HashSet::new();
    let unwatched = interleave_spot(
        trend_unwatched,
        fresh_unwatched,
        &mut seen_tkeys,
        &mut seen_items,
    );
    let watched = interleave_spot(
        trend_watched,
        fresh_watched,
        &mut seen_tkeys,
        &mut seen_items,
    );

    let last_seen = store
        .last_impression_days(&[0], &["spotlight"], day - SPOT_COOLDOWN_DAYS, day)
        .unwrap_or_default();
    let mut cands = apply_cooldown(unwatched, &last_seen, |c| c.tkey.clone());
    cands.extend(apply_cooldown(watched, &last_seen, |c| c.tkey.clone()));

    let mut spot = Vec::new();
    for (n, c) in cands.into_iter().enumerate() {
        if spot.len() >= SPOT_BUF || n >= 80 {
            break;
        }
        ensure_details(store, clients, &c.item).await;
        let ok = store
            .details(ProfileId::DEFAULT, &c.item) // backdrop and play target: not per profile
            .ok()
            .flatten()
            .is_some_and(|d| !d.backdrop.is_empty() && d.play.is_some());
        if ok {
            spot.push(c.item);
        }
    }
    spot
}

/// Unwatched, unstarted Jellyfin movies and shows, newest addition first.
pub fn jellyfin_fresh(store: &Store) -> Result<Vec<ItemRef>> {
    let mut st = store.conn.prepare(
        "SELECT id, kind FROM jellyfin_items i WHERE played=0 AND position_secs=0
         AND NOT EXISTS (SELECT 1 FROM jellyfin_episodes e WHERE e.series_id=i.id AND (e.played=1 OR e.position_secs>0))
         ORDER BY date_added DESC LIMIT 60",
    )?;
    let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = Vec::new();
    for r in rows {
        let (id, k) = r?;
        out.push(ItemRef::jf(
            if k == "show" { Kind::Show } else { Kind::Movie },
            id,
        ));
    }
    Ok(out)
}

/// Jellyfin movies and shows ordered by unwatched/unstarted first, then newest addition (`LIMIT 60`).
pub fn jellyfin_additions(store: &Store) -> Result<Vec<(ItemRef, bool)>> {
    let mut st = store.conn.prepare(
        "SELECT id, kind,
                (played != 0 OR position_secs > 0
                 OR EXISTS (SELECT 1 FROM jellyfin_episodes e
                            WHERE e.series_id=i.id AND (e.played=1 OR e.position_secs>0))) AS seen
         FROM jellyfin_items i
         ORDER BY seen ASC, date_added DESC LIMIT 60",
    )?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, bool>(2)?,
        ))
    })?;
    let mut out = Vec::new();
    for r in rows {
        let (id, k, seen) = r?;
        out.push((
            ItemRef::jf(if k == "show" { Kind::Show } else { Kind::Movie }, id),
            seen,
        ));
    }
    Ok(out)
}

/// Trex "Trending": the Trakt titles that resolved to non-CAM Trex copies, with 7-day
/// impression cooldown demotion and posters, buffered up to [`ROW_BUF`]. Without Trakt,
/// the best-rated recent titles stand in.
pub async fn trex_trending(
    store: &mut Store,
    clients: &Clients,
    kind: Kind,
    resolved: &[Resolved],
    this_year: i32,
    day: i64,
    last_seen: &HashMap<String, i64>,
) -> Vec<ItemRef> {
    let mut cands: Vec<ItemRef> = resolved
        .iter()
        .filter(|r| r.item.source == Source::Trex && r.pref < 2)
        .map(|r| r.item.clone())
        .collect();
    if cands.is_empty() {
        cands = trex_top_recent(store, kind, this_year).unwrap_or_default();
    }
    let min_day = day - TREND_COOLDOWN_DAYS;
    let active_seen: HashMap<String, i64> = last_seen
        .iter()
        .filter(|(_, &d)| d >= min_day && d < day)
        .map(|(k, &d)| (k.clone(), d))
        .collect();
    let cands = apply_cooldown(cands, &active_seen, |it| discover::item_keys(store, it).0);
    let mut out = Vec::new();
    for (n, it) in cands.iter().enumerate() {
        if out.len() >= ROW_BUF || n >= 2 * ROW_BUF {
            break;
        }
        ensure_details(store, clients, it).await;
        if has_poster(store, it) {
            out.push(it.clone());
        }
    }
    out
}

/// Best-rated recent non-CAM titles (Trending stand-in without Trakt).
pub fn trex_top_recent(store: &Store, kind: Kind, this_year: i32) -> Result<Vec<ItemRef>> {
    let (tbl, idc) = if kind == Kind::Movie {
        ("trex_movies", "stream_id")
    } else {
        ("trex_series", "series_id")
    };
    let mut st = store.conn.prepare(&store.g(&format!(
        "SELECT {idc} FROM {tbl} WHERE canon=1 AND pref<2 AND rating > 0 AND rating < 9.9 AND year >= ?
         ORDER BY rating DESC LIMIT 60"
    ))?)?;
    let ids = st
        .query_map([this_year - 1], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids
        .into_iter()
        .map(|i| ItemRef::trex(kind, i.to_string()))
        .collect())
}

/// Trex "New": the provider's new-releases category when configured, else the newest
/// non-CAM titles; items added within the last 14 days stay pinned at the front, while older
/// candidates rotate daily with 14-day cooldown; one copy per title, nothing already in
/// Trending, with posters, buffered up to [`ROW_BUF`].
pub fn trex_new(
    store: &Store,
    kind: Kind,
    new_category: &str,
    trending: &[ItemRef],
    now_ts: i64,
    day: i64,
    last_seen: &HashMap<String, i64>,
) -> Result<Vec<ItemRef>> {
    let movie = kind == Kind::Movie;
    let (tbl, idc, mt, order) = if movie {
        ("trex_movies", "stream_id", "trex_movie_cat", "added")
    } else {
        (
            "trex_series",
            "series_id",
            "trex_series_cat",
            "last_modified",
        )
    };
    let sql = if new_category.is_empty() {
        format!(
            "SELECT m.{idc}, m.dkey, m.{order} FROM {tbl} m WHERE m.pref < 2 ORDER BY m.{order} DESC LIMIT 200"
        )
    } else {
        format!(
            "SELECT m.{idc}, m.dkey, m.{order} FROM {tbl} m JOIN {mt} c ON c.{idc}=m.{idc} WHERE c.cat_id=?1 AND m.pref < 2 ORDER BY m.{order} DESC LIMIT 200"
        )
    };
    let mut st = store.conn.prepare(&store.g(&sql)?)?;
    let rows: Vec<(i64, String, i64)> = if new_category.is_empty() {
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?
    } else {
        st.query_map([new_category], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    let trend_keys: HashSet<String> = trending
        .iter()
        .flat_map(|t| discover::item_keys(store, t).1)
        .collect();
    let recent_cutoff = now_ts - NEW_COOLDOWN_DAYS * 86400;
    let mut seen = HashSet::new();
    let mut recent = Vec::new();
    let mut older = Vec::new();
    for (id, dkey, added_ts) in rows {
        let item = ItemRef::trex(kind, id.to_string());
        if !has_poster(store, &item) {
            continue;
        }
        let (tkey, keys) = discover::item_keys(store, &item);
        if !keys.is_disjoint(&trend_keys) || !seen.insert(dkey) {
            continue;
        }
        if added_ts >= recent_cutoff {
            recent.push(item);
        } else {
            older.push((item, tkey));
        }
    }
    older.sort_by_key(|(_, tkey)| discover::day_hash(day, 0x4E45_5700, tkey));
    let min_day = day - NEW_COOLDOWN_DAYS;
    let active_seen: HashMap<String, i64> = last_seen
        .iter()
        .filter(|(_, &d)| d >= min_day && d < day)
        .map(|(k, &d)| (k.clone(), d))
        .collect();
    let older = apply_cooldown(older, &active_seen, |(_, tkey)| tkey.clone());
    let mut out = recent;
    out.extend(older.into_iter().map(|(item, _)| item));
    out.truncate(ROW_BUF);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_whole_rows() {
        assert_eq!(trim8((0..20).collect::<Vec<_>>()).len(), 16);
        assert_eq!(trim8((0..15).collect::<Vec<_>>()).len(), 8);
        assert!(trim8((0..7).collect::<Vec<_>>()).is_empty());
    }
}
