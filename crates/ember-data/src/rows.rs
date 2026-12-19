//! Computed rows, ported from the nightly job (`ember_nightly.py`): Spotlight and Trex
//! New / Trending (Home's "Trending movies/shows", "New movies/shows"). Runs on the sync
//! thread; the UI only reads the resulting `home_rows`. ("Because you watched" was removed
//! from the Kodi setup on purpose and is not built here either.)

use crate::clients::jellyfin::Jellyfin;
use crate::clients::mdblist::{LookupIds, Mdblist};
use crate::clients::trakt::{Trakt, TraktTitle};
use crate::clients::xtream::Xtream;
use crate::model::{ItemRef, Kind, ProfileId, Source};
use crate::store::{Result, Store};
use crate::text::match_key;
use rusqlite::{params, OptionalExtension};
use std::collections::HashSet;

/// Cards per row: two whole rows of 8 at most.
pub const ROW_MAX: usize = 16;
pub const SPOT_N: usize = 5;
/// Candidate pools rotated daily so Spotlight changes each morning.
pub const SPOT_POOL: usize = 12;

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
}

/// Trakt titles → playable items, Jellyfin first (unwatched only), else Trex; deduped.
pub fn resolve(store: &Store, kind: Kind, titles: &[TraktTitle]) -> Result<Vec<Resolved>> {
    let mut out: Vec<Resolved> = Vec::new();
    for t in titles {
        let r = match find_jellyfin(store, kind, t)? {
            Some((_, true)) => continue,
            Some((id, false)) => Resolved {
                item: ItemRef::jf(kind, id),
                pref: 0,
            },
            None => match find_trex(store, kind, t)? {
                Some((id, pref)) => Resolved {
                    item: ItemRef::trex(kind, id.to_string()),
                    pref,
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

fn rotate<T: Clone>(v: &[T], start: usize, pool: usize, by: i64) -> Vec<T> {
    if v.len() <= start + 1 {
        return v.to_vec();
    }
    let end = v.len().min(pool);
    let p = &v[start..end];
    let off = (by.rem_euclid(p.len() as i64)) as usize;
    let mut out = v[..start].to_vec();
    out.extend_from_slice(&p[off..]);
    out.extend_from_slice(&p[..off]);
    out.extend_from_slice(&v[end..]);
    out
}

/// Spotlight: Trakt's weekly most-watched (movies and shows interleaved, CAM-only copies
/// dropped) alternating with the newest unwatched Jellyfin additions (the newest stays first),
/// both pools rotated daily. Only items with a backdrop make it.
pub async fn spotlight(
    store: &mut Store,
    clients: &Clients,
    movies: &[Resolved],
    shows: &[Resolved],
    day: i64,
) -> Vec<ItemRef> {
    let mut trend: Vec<ItemRef> = Vec::new();
    let (mut mi, mut si) = (movies.iter(), shows.iter());
    loop {
        let (m, s) = (mi.next(), si.next());
        if m.is_none() && s.is_none() {
            break;
        }
        for r in [m, s].into_iter().flatten() {
            if !(r.item.source == Source::Trex && r.pref >= 2) {
                trend.push(r.item.clone());
            }
        }
    }
    let fresh = jellyfin_fresh(store).unwrap_or_default();
    let fresh = if fresh.len() > 2 {
        rotate(&fresh, 1, SPOT_POOL, day * 2)
    } else {
        fresh
    };
    let trend = if trend.len() > 1 {
        rotate(&trend, 0, SPOT_POOL, day * 3)
    } else {
        trend
    };
    let (mut ti, mut fi) = (0usize, 0usize);
    let mut spot: Vec<ItemRef> = Vec::new();
    for _ in 0..60 {
        if spot.len() >= SPOT_N {
            break;
        }
        let take_trend = spot.len().is_multiple_of(2);
        let next = if take_trend && ti < trend.len() {
            ti += 1;
            &trend[ti - 1]
        } else if fi < fresh.len() {
            fi += 1;
            &fresh[fi - 1]
        } else if ti < trend.len() {
            ti += 1;
            &trend[ti - 1]
        } else {
            break;
        };
        if spot.contains(next) {
            continue;
        }
        ensure_details(store, clients, next).await;
        let ok = store
            .details(ProfileId::DEFAULT, next) // backdrop and play target: not per profile
            .ok()
            .flatten()
            .is_some_and(|d| !d.backdrop.is_empty() && d.play.is_some());
        if ok {
            spot.push(next.clone());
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

fn trex_keys(store: &Store, item: &ItemRef) -> HashSet<String> {
    let (tbl, idc) = if item.kind == Kind::Movie {
        ("trex_movies", "stream_id")
    } else {
        ("trex_series", "series_id")
    };
    let sql = store
        .g(&format!("SELECT tmdb, mkey, year FROM {tbl} WHERE {idc}=?"))
        .unwrap_or_default();
    let row: Option<(Option<String>, String, Option<i32>)> = store
        .conn
        .query_row(&sql, [item.id.parse::<i64>().unwrap_or(-1)], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()
        .ok()
        .flatten();
    let mut k = HashSet::new();
    if let Some((tmdb, mkey, year)) = row {
        if let Some(t) = tmdb {
            k.insert(format!("t:{t}"));
        }
        k.insert(format!(
            "m:{mkey}|{}",
            year.map(|y| y.to_string()).unwrap_or_default()
        ));
    }
    k
}

/// Trex "Trending": the Trakt titles that resolved to non-CAM Trex copies, with posters,
/// whole rows. Without Trakt, the best-rated recent titles stand in.
pub async fn trex_trending(
    store: &mut Store,
    clients: &Clients,
    kind: Kind,
    resolved: &[Resolved],
    this_year: i32,
) -> Vec<ItemRef> {
    let mut cands: Vec<ItemRef> = resolved
        .iter()
        .filter(|r| r.item.source == Source::Trex && r.pref < 2)
        .map(|r| r.item.clone())
        .collect();
    if cands.is_empty() {
        cands = trex_top_recent(store, kind, this_year).unwrap_or_default();
    }
    let mut out = Vec::new();
    for (n, it) in cands.iter().enumerate() {
        if out.len() >= ROW_MAX || n >= 3 * ROW_MAX {
            break;
        }
        ensure_details(store, clients, it).await;
        if has_poster(store, it) {
            out.push(it.clone());
        }
    }
    trim8(out)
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
/// non-CAM titles; one copy per title, nothing already in Trending, with posters.
pub fn trex_new(
    store: &Store,
    kind: Kind,
    new_category: &str,
    trending: &[ItemRef],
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
        format!("SELECT m.{idc}, m.dkey FROM {tbl} m WHERE m.pref < 2 ORDER BY m.{order} DESC LIMIT 200")
    } else {
        format!(
            "SELECT m.{idc}, m.dkey FROM {tbl} m JOIN {mt} c ON c.{idc}=m.{idc} WHERE c.cat_id=?1 ORDER BY m.{order} DESC LIMIT 200"
        )
    };
    let mut st = store.conn.prepare(&store.g(&sql)?)?;
    let rows: Vec<(i64, String)> = if new_category.is_empty() {
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?
    } else {
        st.query_map([new_category], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    let trend_keys: HashSet<String> = trending.iter().flat_map(|t| trex_keys(store, t)).collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (id, dkey) in rows {
        if out.len() >= ROW_MAX {
            break;
        }
        let item = ItemRef::trex(kind, id.to_string());
        if !seen.insert(dkey)
            || !trex_keys(store, &item).is_disjoint(&trend_keys)
            || !has_poster(store, &item)
        {
            continue;
        }
        out.push(item);
    }
    Ok(trim8(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_and_rotate() {
        assert_eq!(trim8((0..20).collect::<Vec<_>>()).len(), 16);
        assert_eq!(trim8((0..15).collect::<Vec<_>>()).len(), 8);
        assert!(trim8((0..7).collect::<Vec<_>>()).is_empty());
        // first element pinned, pool of the next 3 rotated by 1
        assert_eq!(rotate(&[0, 1, 2, 3, 4], 1, 4, 1), vec![0, 2, 3, 1, 4]);
        assert_eq!(rotate(&[0, 1, 2], 0, 12, 4), vec![1, 2, 0]);
    }
}
