//! Canonical title keys, deterministic daily hashing, and discovery helpers.

use crate::clients::trakt::TraktTitle;
use crate::model::{ItemRef, Kind, ProfileId, Source};
use crate::rows::{apply_cooldown, lookup_ids, resolve, trim8, Clients, ROW_BUF};
use crate::store::{now, Result, Store};
use crate::text::match_key;
use rusqlite::{types::Value, OptionalExtension};
use std::collections::{HashMap, HashSet};

/// Cooldown window (days) before a title or theme reappears in daily discovery rows.
pub const DISCOVERY_COOLDOWN_DAYS: i64 = 21;

const THEME_MIN_IDEAL: usize = 16;
const THEME_MIN_FALLBACK: usize = 8;

/// A curated theme specification for [`daily_theme`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThemeSpec {
    pub id: &'static str,
    pub title: &'static str,
    pub kind: Option<Kind>,
    pub genre_terms: &'static [&'static str],
    pub year_min: Option<i32>,
    pub year_max: Option<i32>,
    pub min_rating: f64,
}

/// Curated deck of 24 rotating themes spanning genres and eras.
pub const THEME_DECK: &[ThemeSpec] = &[
    ThemeSpec {
        id: "90s_thrillers",
        title: "90s Thrillers",
        kind: Some(Kind::Movie),
        genre_terms: &["thriller"],
        year_min: Some(1990),
        year_max: Some(1999),
        min_rating: 6.8,
    },
    ThemeSpec {
        id: "2000s_scifi",
        title: "2000s Sci-Fi",
        kind: None,
        genre_terms: &["sci-fi", "science fiction"],
        year_min: Some(2000),
        year_max: Some(2009),
        min_rating: 6.8,
    },
    ThemeSpec {
        id: "acclaimed_dramas",
        title: "Acclaimed Dramas",
        kind: None,
        genre_terms: &["drama"],
        year_min: None,
        year_max: None,
        min_rating: 7.5,
    },
    ThemeSpec {
        id: "modern_crime",
        title: "Modern Crime",
        kind: None,
        genre_terms: &["crime"],
        year_min: Some(2015),
        year_max: None,
        min_rating: 7.0,
    },
    ThemeSpec {
        id: "classic_comedies",
        title: "Classic Comedies",
        kind: Some(Kind::Movie),
        genre_terms: &["comedy"],
        year_min: None,
        year_max: Some(2005),
        min_rating: 6.8,
    },
    ThemeSpec {
        id: "action_adventure",
        title: "Action & Adventure",
        kind: None,
        genre_terms: &["action", "adventure"],
        year_min: None,
        year_max: None,
        min_rating: 7.0,
    },
    ThemeSpec {
        id: "late_night_horror",
        title: "Late-Night Horror",
        kind: None,
        genre_terms: &["horror"],
        year_min: None,
        year_max: None,
        min_rating: 6.5,
    },
    ThemeSpec {
        id: "animated_gems",
        title: "Animated Gems",
        kind: None,
        genre_terms: &["animation", "animated", "anime"],
        year_min: None,
        year_max: None,
        min_rating: 7.0,
    },
    ThemeSpec {
        id: "docs_true_crime",
        title: "Documentaries & True Crime",
        kind: None,
        genre_terms: &["documentary", "true crime"],
        year_min: None,
        year_max: None,
        min_rating: 7.0,
    },
    ThemeSpec {
        id: "mystery_suspense",
        title: "Mystery & Suspense",
        kind: None,
        genre_terms: &["mystery", "suspense", "thriller"],
        year_min: None,
        year_max: None,
        min_rating: 7.0,
    },
    ThemeSpec {
        id: "80s_classics",
        title: "80s Classics",
        kind: None,
        genre_terms: &[],
        year_min: Some(1980),
        year_max: Some(1989),
        min_rating: 7.0,
    },
    ThemeSpec {
        id: "fantasy_worlds",
        title: "Fantasy Worlds",
        kind: None,
        genre_terms: &["fantasy"],
        year_min: None,
        year_max: None,
        min_rating: 6.8,
    },
    ThemeSpec {
        id: "war_history",
        title: "War & History",
        kind: None,
        genre_terms: &["war", "history"],
        year_min: None,
        year_max: None,
        min_rating: 7.0,
    },
    ThemeSpec {
        id: "scifi_series",
        title: "Sci-Fi Series",
        kind: Some(Kind::Show),
        genre_terms: &["sci-fi", "science fiction"],
        year_min: None,
        year_max: None,
        min_rating: 7.0,
    },
    ThemeSpec {
        id: "bingeable_thrillers",
        title: "Bingeable Thrillers",
        kind: Some(Kind::Show),
        genre_terms: &["thriller", "crime", "mystery"],
        year_min: None,
        year_max: None,
        min_rating: 7.2,
    },
    ThemeSpec {
        id: "family_movie_night",
        title: "Family Movie Night",
        kind: Some(Kind::Movie),
        genre_terms: &["family", "animation"],
        year_min: None,
        year_max: None,
        min_rating: 6.8,
    },
    ThemeSpec {
        id: "feel_good_comedies",
        title: "Feel-Good Comedies",
        kind: None,
        genre_terms: &["comedy"],
        year_min: Some(2006),
        year_max: None,
        min_rating: 6.8,
    },
    ThemeSpec {
        id: "modern_scifi",
        title: "Modern Sci-Fi",
        kind: None,
        genre_terms: &["sci-fi", "science fiction"],
        year_min: Some(2015),
        year_max: None,
        min_rating: 7.0,
    },
    ThemeSpec {
        id: "critically_acclaimed",
        title: "Critically Acclaimed",
        kind: None,
        genre_terms: &[],
        year_min: None,
        year_max: None,
        min_rating: 7.8,
    },
    ThemeSpec {
        id: "2010s_hidden_gems",
        title: "2010s Hidden Gems",
        kind: None,
        genre_terms: &[],
        year_min: Some(2010),
        year_max: Some(2019),
        min_rating: 7.2,
    },
    ThemeSpec {
        id: "crime_heist",
        title: "Crime & Heist",
        kind: None,
        genre_terms: &["crime"],
        year_min: None,
        year_max: None,
        min_rating: 7.0,
    },
    ThemeSpec {
        id: "drama_series",
        title: "Drama Series",
        kind: Some(Kind::Show),
        genre_terms: &["drama"],
        year_min: None,
        year_max: None,
        min_rating: 7.3,
    },
    ThemeSpec {
        id: "comedy_series",
        title: "Comedy Series",
        kind: Some(Kind::Show),
        genre_terms: &["comedy"],
        year_min: None,
        year_max: None,
        min_rating: 7.0,
    },
    ThemeSpec {
        id: "classic_cinema",
        title: "Classic Cinema",
        kind: Some(Kind::Movie),
        genre_terms: &[],
        year_min: None,
        year_max: Some(1989),
        min_rating: 7.4,
    },
];

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

/// Deterministic 64-bit hash using FNV-1a followed by a splitmix64 mixer.
pub fn day_hash(day: i64, salt: u64, key: &str) -> u64 {
    let mut h = FNV_OFFSET;
    for b in day.to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    for b in salt.to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    for &b in key.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    h = h.wrapping_add(0x9e37_79b9_7f4a_7c15);
    h = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

fn clean_id(v: Option<&str>) -> Option<&str> {
    v.map(str::trim)
        .filter(|s| !s.is_empty() && *s != "0" && *s != "None")
}

/// Canonical title key: `tmdb:<id>` when a valid TMDb ID is present, else `m:<mkey>|<year>`.
pub fn canonical_tkey(tmdb: Option<&str>, mkey: &str, year: Option<i32>) -> String {
    if let Some(t) = clean_id(tmdb) {
        return format!("tmdb:{t}");
    }
    match year {
        Some(y) => format!("m:{mkey}|{y}"),
        None => format!("m:{mkey}|"),
    }
}

pub(crate) fn keys_for_meta(
    item: &ItemRef,
    tmdb: Option<&str>,
    imdb: Option<&str>,
    mkey: &str,
    year: Option<i32>,
) -> (String, HashSet<String>) {
    let mut keys = HashSet::new();
    let ref_key = format!("ref:{item}");
    keys.insert(ref_key.clone());
    if let Some(t) = clean_id(tmdb) {
        keys.insert(format!("tmdb:{t}"));
    }
    if let Some(i) = clean_id(imdb) {
        keys.insert(format!("imdb:{i}"));
    }
    if !mkey.is_empty() {
        keys.insert(canonical_tkey(None, mkey, year));
    }
    let primary = if clean_id(tmdb).is_some() || !mkey.is_empty() {
        canonical_tkey(tmdb, mkey, year)
    } else {
        ref_key
    };
    (primary, keys)
}

fn trex_imdb(store: &Store, kind: &str, id: &str) -> Option<String> {
    store
        .trex_details(kind, id)
        .ok()
        .flatten()
        .and_then(|(_, v)| {
            v.get("imdb_id")
                .or_else(|| v.get("info").and_then(|sub| sub.get("imdb_id")))
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| s.starts_with("tt"))
                .map(str::to_string)
        })
}

struct ItemMeta {
    tmdb: Option<String>,
    imdb: Option<String>,
    mkey: String,
    year: Option<i32>,
}

fn trex_meta(store: &Store, sql: &str, id: i64, kind: &str, raw_id: &str) -> Option<ItemMeta> {
    let (tmdb, mkey, year) = store
        .g(sql)
        .ok()
        .and_then(|q| store.conn.prepare_cached(&q).ok())
        .and_then(|mut st| {
            st.query_row([id], |r| {
                let tmdb: Option<String> = r.get(0)?;
                let mkey: String = r.get(1)?;
                let year: Option<i32> = r.get(2)?;
                let title: String = r.get(3)?;
                let mk = if mkey.is_empty() && !title.is_empty() {
                    match_key(&title)
                } else {
                    mkey
                };
                Ok((tmdb, mk, year))
            })
            .optional()
            .ok()
            .flatten()
        })?;
    Some(ItemMeta {
        tmdb,
        imdb: trex_imdb(store, kind, raw_id),
        mkey,
        year,
    })
}

/// Returns `(primary_tkey, all_keys)` for `item`, querying `jellyfin_items`, `trex_movies`,
/// or `trex_series`. `all_keys` includes `tmdb:<id>`, `imdb:<id>`, `m:<mkey>|<year>`, and
/// always `ref:<source>:<kind>:<id>`.
pub fn item_keys(store: &Store, item: &ItemRef) -> (String, HashSet<String>) {
    let ref_key = format!("ref:{item}");
    let meta: Option<ItemMeta> = match (item.source, item.kind) {
        (Source::Jellyfin, Kind::Movie | Kind::Show) => store
            .conn
            .prepare_cached("SELECT tmdb, imdb, mkey, year, title FROM jellyfin_items WHERE id=?")
            .ok()
            .and_then(|mut st| {
                st.query_row([&item.id], |r| {
                    let tmdb: Option<String> = r.get(0)?;
                    let imdb: Option<String> = r.get(1)?;
                    let mkey: String = r.get(2)?;
                    let year: Option<i32> = r.get(3)?;
                    let title: String = r.get(4)?;
                    let mk = if mkey.is_empty() && !title.is_empty() {
                        match_key(&title)
                    } else {
                        mkey
                    };
                    Ok(ItemMeta {
                        tmdb,
                        imdb,
                        mkey: mk,
                        year,
                    })
                })
                .optional()
                .ok()
                .flatten()
            }),
        (Source::Trex, Kind::Movie) => item.id.parse::<i64>().ok().and_then(|id| {
            trex_meta(
                store,
                "SELECT tmdb, mkey, year, title FROM trex_movies WHERE stream_id=?",
                id,
                "movie",
                &item.id,
            )
        }),
        (Source::Trex, Kind::Show) => item.id.parse::<i64>().ok().and_then(|id| {
            trex_meta(
                store,
                "SELECT tmdb, mkey, year, title FROM trex_series WHERE series_id=?",
                id,
                "show",
                &item.id,
            )
        }),
        (_, Kind::Episode) => None,
    };

    match meta {
        Some(m) => keys_for_meta(
            item,
            m.tmdb.as_deref(),
            m.imdb.as_deref(),
            &m.mkey,
            m.year,
        ),
        None => {
            let mut set = HashSet::new();
            set.insert(ref_key.clone());
            (ref_key, set)
        }
    }
}

struct PickCand {
    item: ItemRef,
    tkey: String,
    played_default: bool,
}

#[allow(clippy::too_many_arguments)]
fn push_cand(
    out: &mut Vec<PickCand>,
    seen_tkeys: &mut HashSet<String>,
    exclude_tkeys: &HashSet<String>,
    item: ItemRef,
    tmdb: Option<&str>,
    imdb: Option<&str>,
    mkey: &str,
    year: Option<i32>,
    title: &str,
    played_default: bool,
) {
    let mk = if mkey.is_empty() && !title.is_empty() {
        match_key(title)
    } else {
        mkey.to_string()
    };
    let (tkey, all_keys) = keys_for_meta(&item, tmdb, imdb, &mk, year);
    if !all_keys.is_disjoint(exclude_tkeys) {
        return;
    }
    if !all_keys.is_disjoint(seen_tkeys) {
        return;
    }
    seen_tkeys.extend(all_keys);
    out.push(PickCand {
        item,
        tkey,
        played_default,
    });
}

fn interleave_picks(movies: Vec<PickCand>, shows: Vec<PickCand>) -> Vec<PickCand> {
    let mut out = Vec::with_capacity(movies.len() + shows.len());
    let (mut mi, mut si) = (movies.into_iter(), shows.into_iter());
    loop {
        let (m, s) = (mi.next(), si.next());
        if m.is_none() && s.is_none() {
            break;
        }
        if let Some(m) = m {
            out.push(m);
        }
        if let Some(s) = s {
            out.push(s);
        }
    }
    out
}

/// Curated daily picks across Jellyfin and Trex (rating >= 7.0 and < 9.9, non-CAM, poster
/// required), preferring Jellyfin over Trex on canonical key collisions, sorted by
/// `(played_default, day_hash(day, 1, tkey))`, demoted by 21-day `discovery` cooldown,
/// interleaved 1:1 between movies and shows, and capped at [`ROW_BUF`].
pub fn daily_picks(
    store: &Store,
    day: i64,
    exclude_tkeys: &HashSet<String>,
) -> Result<Vec<ItemRef>> {
    let mut seen_tkeys = HashSet::new();
    let mut cands = Vec::new();

    {
        let mut st = store.conn.prepare(
            "SELECT id, kind, title, mkey, year, tmdb, imdb,
                    (played != 0 OR position_secs > 0
                     OR EXISTS (SELECT 1 FROM jellyfin_episodes e
                                WHERE e.series_id=i.id AND (e.played=1 OR e.position_secs>0))) AS seen
             FROM jellyfin_items i
             WHERE kind IN ('movie', 'show')
               AND poster != ''
               AND (rating IS NULL OR (rating >= 7.0 AND rating < 9.9))",
        )?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<i32>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, bool>(7)?,
            ))
        })?;
        for r in rows {
            let (id, kind_s, title, mkey, year, tmdb, imdb, played) = r?;
            let kind = if kind_s == "show" {
                Kind::Show
            } else {
                Kind::Movie
            };
            push_cand(
                &mut cands,
                &mut seen_tkeys,
                exclude_tkeys,
                ItemRef::jf(kind, id),
                tmdb.as_deref(),
                imdb.as_deref(),
                &mkey,
                year,
                &title,
                played,
            );
        }
    }

    {
        let mut st = store.conn.prepare(&store.g(
            "SELECT stream_id, title, mkey, year, tmdb
             FROM trex_movies
             WHERE canon = 1 AND pref < 2 AND icon != '' AND rating >= 7.0 AND rating < 9.9",
        )?)?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<i32>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })?;
        for r in rows {
            let (id, title, mkey, year, tmdb) = r?;
            push_cand(
                &mut cands,
                &mut seen_tkeys,
                exclude_tkeys,
                ItemRef::trex(Kind::Movie, id.to_string()),
                tmdb.as_deref(),
                None,
                &mkey,
                year,
                &title,
                false,
            );
        }
    }

    {
        let mut st = store.conn.prepare(&store.g(
            "SELECT series_id, title, mkey, year, tmdb
             FROM trex_series
             WHERE canon = 1 AND pref < 2 AND cover != '' AND rating >= 7.0 AND rating < 9.9",
        )?)?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<i32>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })?;
        for r in rows {
            let (id, title, mkey, year, tmdb) = r?;
            push_cand(
                &mut cands,
                &mut seen_tkeys,
                exclude_tkeys,
                ItemRef::trex(Kind::Show, id.to_string()),
                tmdb.as_deref(),
                None,
                &mkey,
                year,
                &title,
                false,
            );
        }
    }

    let last_seen =
        store.last_impression_days(&[0], &["discovery"], day - DISCOVERY_COOLDOWN_DAYS, day)?;

    let mut movies = Vec::new();
    let mut shows = Vec::new();
    for c in cands {
        if c.item.kind == Kind::Show {
            shows.push(c);
        } else {
            movies.push(c);
        }
    }
    movies.sort_by_key(|c| (c.played_default, day_hash(day, 1, &c.tkey)));
    shows.sort_by_key(|c| (c.played_default, day_hash(day, 1, &c.tkey)));

    let (mut fresh_unwatched_m, mut fresh_watched_m, mut cooled_m) =
        (Vec::new(), Vec::new(), Vec::new());
    for c in movies {
        if last_seen.contains_key(&c.tkey) {
            cooled_m.push(c);
        } else if c.played_default {
            fresh_watched_m.push(c);
        } else {
            fresh_unwatched_m.push(c);
        }
    }
    let (mut fresh_unwatched_s, mut fresh_watched_s, mut cooled_s) =
        (Vec::new(), Vec::new(), Vec::new());
    for c in shows {
        if last_seen.contains_key(&c.tkey) {
            cooled_s.push(c);
        } else if c.played_default {
            fresh_watched_s.push(c);
        } else {
            fresh_unwatched_s.push(c);
        }
    }

    let mut ordered = interleave_picks(fresh_unwatched_m, fresh_unwatched_s);
    ordered.extend(interleave_picks(fresh_watched_m, fresh_watched_s));
    let cooled = apply_cooldown(
        interleave_picks(cooled_m, cooled_s),
        &last_seen,
        |c| c.tkey.clone(),
    );
    ordered.extend(cooled);
    ordered.truncate(ROW_BUF);
    Ok(ordered.into_iter().map(|c| c.item).collect())
}

fn append_term_ors(sql: &mut String, args: &mut Vec<Value>, expr: &str, terms: &[&str]) {
    sql.push('(');
    for (idx, term) in terms.iter().enumerate() {
        if idx > 0 {
            sql.push_str(" OR ");
        }
        sql.push_str("INSTR(LOWER(");
        sql.push_str(expr);
        sql.push_str("), ?) > 0");
        args.push(Value::Text(term.to_ascii_lowercase()));
    }
    sql.push(')');
}

fn append_year_bounds(
    sql: &mut String,
    args: &mut Vec<Value>,
    col: &str,
    year_min: Option<i32>,
    year_max: Option<i32>,
) {
    if let Some(ymin) = year_min {
        sql.push_str(" AND ");
        sql.push_str(col);
        sql.push_str(" >= ?");
        args.push(Value::Integer(i64::from(ymin)));
    }
    if let Some(ymax) = year_max {
        sql.push_str(" AND ");
        sql.push_str(col);
        sql.push_str(" <= ?");
        args.push(Value::Integer(i64::from(ymax)));
    }
}

fn query_theme_items(
    store: &Store,
    theme: &ThemeSpec,
    day: i64,
    exclude_tkeys: &HashSet<String>,
    last_seen: &HashMap<String, i64>,
) -> Result<Vec<ItemRef>> {
    if theme.kind == Some(Kind::Episode) {
        return Ok(Vec::new());
    }

    let mut seen_tkeys = HashSet::new();
    let mut cands = Vec::new();

    // Jellyfin items
    {
        let mut sql = String::from(
            "SELECT i.id, i.kind, i.title, i.mkey, i.year, i.tmdb, i.imdb,
                    (i.played != 0 OR i.position_secs > 0
                     OR EXISTS (SELECT 1 FROM jellyfin_episodes e
                                WHERE e.series_id=i.id AND (e.played=1 OR e.position_secs>0))) AS seen
             FROM jellyfin_items i
             WHERE i.poster != '' AND i.rating >= ? AND i.rating < 9.9",
        );
        let mut args = vec![Value::Real(theme.min_rating)];
        match theme.kind {
            Some(Kind::Movie) => sql.push_str(" AND i.kind = 'movie'"),
            Some(Kind::Show) => sql.push_str(" AND i.kind = 'show'"),
            _ => sql.push_str(" AND i.kind IN ('movie', 'show')"),
        }
        append_year_bounds(&mut sql, &mut args, "i.year", theme.year_min, theme.year_max);
        if !theme.genre_terms.is_empty() {
            sql.push_str(" AND ");
            append_term_ors(&mut sql, &mut args, "i.genres", theme.genre_terms);
        }
        let mut st = store.conn.prepare(&sql)?;
        let rows = st.query_map(rusqlite::params_from_iter(args), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<i32>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, bool>(7)?,
            ))
        })?;
        for r in rows {
            let (id, kind_s, title, mkey, year, tmdb, imdb, played) = r?;
            let kind = if kind_s == "show" {
                Kind::Show
            } else {
                Kind::Movie
            };
            push_cand(
                &mut cands,
                &mut seen_tkeys,
                exclude_tkeys,
                ItemRef::jf(kind, id),
                tmdb.as_deref(),
                imdb.as_deref(),
                &mkey,
                year,
                &title,
                played,
            );
        }
    }

    // Trex movies
    if matches!(theme.kind, None | Some(Kind::Movie)) {
        let mut sql = String::from(
            "SELECT m.stream_id, m.title, m.mkey, m.year, m.tmdb
             FROM trex_movies m
             WHERE m.canon = 1 AND m.pref < 2 AND m.icon != '' AND m.rating >= ? AND m.rating < 9.9",
        );
        let mut args = vec![Value::Real(theme.min_rating)];
        append_year_bounds(&mut sql, &mut args, "m.year", theme.year_min, theme.year_max);
        if !theme.genre_terms.is_empty() {
            sql.push_str(
                " AND EXISTS (SELECT 1 FROM trex_movie_cat mc
                              JOIN trex_categories c ON c.kind = 'movie' AND c.id = mc.cat_id
                              WHERE mc.stream_id = m.stream_id AND ",
            );
            append_term_ors(&mut sql, &mut args, "c.name", theme.genre_terms);
            sql.push(')');
        }
        let mut st = store.conn.prepare(&store.g(&sql)?)?;
        let rows = st.query_map(rusqlite::params_from_iter(args), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<i32>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })?;
        for r in rows {
            let (id, title, mkey, year, tmdb) = r?;
            push_cand(
                &mut cands,
                &mut seen_tkeys,
                exclude_tkeys,
                ItemRef::trex(Kind::Movie, id.to_string()),
                tmdb.as_deref(),
                None,
                &mkey,
                year,
                &title,
                false,
            );
        }
    }

    // Trex shows
    if matches!(theme.kind, None | Some(Kind::Show)) {
        let mut sql = String::from(
            "SELECT s.series_id, s.title, s.mkey, s.year, s.tmdb
             FROM trex_series s
             WHERE s.canon = 1 AND s.pref < 2 AND s.cover != '' AND s.rating >= ? AND s.rating < 9.9",
        );
        let mut args = vec![Value::Real(theme.min_rating)];
        append_year_bounds(&mut sql, &mut args, "s.year", theme.year_min, theme.year_max);
        if !theme.genre_terms.is_empty() {
            sql.push_str(" AND (");
            append_term_ors(&mut sql, &mut args, "s.genre", theme.genre_terms);
            sql.push_str(
                " OR EXISTS (SELECT 1 FROM trex_series_cat sc
                              JOIN trex_categories c ON c.kind = 'show' AND c.id = sc.cat_id
                              WHERE sc.series_id = s.series_id AND ",
            );
            append_term_ors(&mut sql, &mut args, "c.name", theme.genre_terms);
            sql.push_str("))");
        }
        let mut st = store.conn.prepare(&store.g(&sql)?)?;
        let rows = st.query_map(rusqlite::params_from_iter(args), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<i32>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })?;
        for r in rows {
            let (id, title, mkey, year, tmdb) = r?;
            push_cand(
                &mut cands,
                &mut seen_tkeys,
                exclude_tkeys,
                ItemRef::trex(Kind::Show, id.to_string()),
                tmdb.as_deref(),
                None,
                &mkey,
                year,
                &title,
                false,
            );
        }
    }

    cands.sort_by_key(|c| (c.played_default, day_hash(day, 3, &c.tkey)));
    let mut cands = apply_cooldown(cands, last_seen, |c| c.tkey.clone());
    cands.truncate(ROW_BUF);
    Ok(cands.into_iter().map(|c| c.item).collect())
}

fn pick_theme_from_list(
    store: &Store,
    themes: &[&ThemeSpec],
    day: i64,
    exclude_tkeys: &HashSet<String>,
    last_seen: &HashMap<String, i64>,
) -> Result<Option<(String, String, Vec<ItemRef>)>> {
    let mut best: Option<(&ThemeSpec, Vec<ItemRef>)> = None;
    for &theme in themes {
        let items = query_theme_items(store, theme, day, exclude_tkeys, last_seen)?;
        if items.len() >= THEME_MIN_IDEAL {
            return Ok(Some((
                theme.id.to_string(),
                theme.title.to_string(),
                items,
            )));
        }
        if items.len() >= THEME_MIN_FALLBACK
            && best.as_ref().is_none_or(|(_, b)| items.len() > b.len())
        {
            best = Some((theme, items));
        }
    }
    Ok(best.map(|(t, items)| (t.id.to_string(), t.title.to_string(), items)))
}

/// Selects today's rotating theme from [`THEME_DECK`], skipping themes recorded within the
/// past [`DISCOVERY_COOLDOWN_DAYS`] days when possible, and returning up to [`ROW_BUF`]
/// matching items (requiring at least 8 items, preferring >= 16).
pub fn daily_theme(
    store: &Store,
    day: i64,
    exclude_tkeys: &HashSet<String>,
) -> Result<Option<(String, String, Vec<ItemRef>)>> {
    let recent = store.recent_themes(day - DISCOVERY_COOLDOWN_DAYS, day)?;
    let last_seen =
        store.last_impression_days(&[0], &["discovery"], day - DISCOVERY_COOLDOWN_DAYS, day)?;

    let mut ordered: Vec<&ThemeSpec> = THEME_DECK.iter().collect();
    ordered.sort_by_key(|t| (recent.contains(t.id), day_hash(day, 2, t.id)));

    let (non_recent, recent_list): (Vec<&ThemeSpec>, Vec<&ThemeSpec>) =
        ordered.into_iter().partition(|t| !recent.contains(t.id));

    if let Some(found) =
        pick_theme_from_list(store, &non_recent, day, exclude_tkeys, &last_seen)?
    {
        return Ok(Some(found));
    }
    pick_theme_from_list(store, &recent_list, day, exclude_tkeys, &last_seen)
}

const TRAKT_RELATED_TTL: i64 = 7 * 86400;

struct SeedEntry {
    item: ItemRef,
    tkey: String,
    all_keys: HashSet<String>,
}

struct ProfileCand {
    item: ItemRef,
    tkey: String,
    all_keys: HashSet<String>,
}

#[allow(clippy::too_many_arguments)]
fn push_profile_cand(
    out: &mut Vec<ProfileCand>,
    seen_keys: &mut HashSet<String>,
    blocked_keys: &HashSet<String>,
    item: ItemRef,
    tmdb: Option<&str>,
    imdb: Option<&str>,
    mkey: &str,
    year: Option<i32>,
    title: &str,
) {
    let mk = if mkey.is_empty() && !title.is_empty() {
        match_key(title)
    } else {
        mkey.to_string()
    };
    let (tkey, all_keys) = keys_for_meta(&item, tmdb, imdb, &mk, year);
    if !all_keys.is_disjoint(blocked_keys) || !all_keys.is_disjoint(seen_keys) {
        return;
    }
    seen_keys.extend(all_keys.iter().cloned());
    out.push(ProfileCand {
        item,
        tkey,
        all_keys,
    });
}

fn profile_seeds_and_mylist_keys(
    store: &Store,
    profile: ProfileId,
) -> Result<(Vec<SeedEntry>, HashSet<String>)> {
    let mut raw: Vec<(i64, ItemRef)> = Vec::new();
    {
        let mut st = store.conn.prepare_cached(
            "SELECT source, kind, id, series_id, updated
             FROM watch_history
             WHERE profile = ?1
               AND (
                 (kind = 'movie' AND (finished != 0 OR (total > 0 AND pos * 10 >= total * 3)))
                 OR (kind = 'episode' AND (finished != 0 OR pos > 0))
                 OR (kind = 'show' AND finished != 0)
               )
             ORDER BY updated DESC",
        )?;
        let rows = st
            .query_map([profile.0], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (source, kind, id, series_id, updated) in rows {
            let Some(src) = Source::parse(&source) else {
                continue;
            };
            let item = match kind.as_str() {
                "movie" => Some(ItemRef::new(src, Kind::Movie, id)),
                "show" => Some(ItemRef::new(src, Kind::Show, id)),
                "episode" => {
                    let sid = if !series_id.is_empty() {
                        series_id
                    } else {
                        match src {
                            Source::Jellyfin => store
                                .conn
                                .prepare_cached(
                                    "SELECT series_id FROM jellyfin_episodes WHERE id = ?",
                                )?
                                .query_row([&id], |r| r.get::<_, String>(0))
                                .optional()?
                                .unwrap_or_default(),
                            Source::Trex => store
                                .conn
                                .prepare_cached(
                                    "SELECT series_id FROM trex_episodes WHERE id = ?",
                                )?
                                .query_row([&id], |r| r.get::<_, i64>(0).map(|n| n.to_string()))
                                .optional()?
                                .unwrap_or_default(),
                        }
                    };
                    if sid.is_empty() {
                        None
                    } else {
                        Some(ItemRef::new(src, Kind::Show, sid))
                    }
                }
                _ => None,
            };
            if let Some(it) = item {
                raw.push((updated, it));
            }
        }
    }

    let mut my_list_keys = HashSet::new();
    {
        let mut st = store.conn.prepare_cached(
            "SELECT source, kind, id, added FROM my_list WHERE profile = ?1 ORDER BY added DESC",
        )?;
        let rows = st
            .query_map([profile.0], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (source, kind, id, added) in rows {
            let (Some(src), Some(k)) = (Source::parse(&source), Kind::parse(&kind)) else {
                continue;
            };
            if k == Kind::Episode {
                continue;
            }
            let it = ItemRef::new(src, k, id);
            let (_, keys) = item_keys(store, &it);
            my_list_keys.extend(keys);
            raw.push((added, it));
        }
    }

    raw.sort_by_key(|a| std::cmp::Reverse(a.0));

    let mut seed_seen = HashSet::new();
    let mut seeds = Vec::new();
    for (_, item) in raw {
        let (tkey, all_keys) = item_keys(store, &item);
        if !all_keys.is_disjoint(&seed_seen) {
            continue;
        }
        seed_seen.extend(all_keys.iter().cloned());
        seeds.push(SeedEntry {
            item,
            tkey,
            all_keys,
        });
        if seeds.len() >= 12 {
            break;
        }
    }
    Ok((seeds, my_list_keys))
}

fn push_genre_tokens(raw: &str, out: &mut Vec<String>, seen: &mut HashSet<String>) {
    for part in raw.split(['/', ',', '&', '|']) {
        let tok = part.trim().to_ascii_lowercase();
        if tok.len() < 2 {
            continue;
        }
        if seen.insert(tok.clone()) {
            out.push(tok.clone());
        }
        if tok == "sci-fi" && seen.insert("science fiction".to_string()) {
            out.push("science fiction".to_string());
        } else if tok == "science fiction" && seen.insert("sci-fi".to_string()) {
            out.push("sci-fi".to_string());
        }
    }
}

fn collect_seed_genres(store: &Store, seeds: &[SeedEntry]) -> Result<Vec<String>> {
    let mut tokens = Vec::new();
    let mut seen = HashSet::new();
    for seed in seeds {
        match (seed.item.source, seed.item.kind) {
            (Source::Jellyfin, Kind::Movie | Kind::Show) => {
                if let Some(genres) = store
                    .conn
                    .prepare_cached("SELECT genres FROM jellyfin_items WHERE id = ?")?
                    .query_row([&seed.item.id], |r| r.get::<_, String>(0))
                    .optional()?
                {
                    push_genre_tokens(&genres, &mut tokens, &mut seen);
                }
            }
            (Source::Trex, Kind::Movie) => {
                if let Ok(id) = seed.item.id.parse::<i64>() {
                    let sql = store.g(
                        "SELECT c.name FROM trex_movie_cat mc
                         JOIN trex_categories c ON c.kind = 'movie' AND c.id = mc.cat_id
                         WHERE mc.stream_id = ?",
                    )?;
                    let mut st = store.conn.prepare_cached(&sql)?;
                    let rows = st.query_map([id], |r| r.get::<_, String>(0))?;
                    for r in rows {
                        push_genre_tokens(&r?, &mut tokens, &mut seen);
                    }
                }
            }
            (Source::Trex, Kind::Show) => {
                if let Ok(id) = seed.item.id.parse::<i64>() {
                    if let Some(genre) = store
                        .conn
                        .prepare_cached(&store.g("SELECT genre FROM trex_series WHERE series_id = ?")?)?
                        .query_row([id], |r| r.get::<_, String>(0))
                        .optional()?
                    {
                        push_genre_tokens(&genre, &mut tokens, &mut seen);
                    }
                    let sql = store.g(
                        "SELECT c.name FROM trex_series_cat sc
                         JOIN trex_categories c ON c.kind = 'show' AND c.id = sc.cat_id
                         WHERE sc.series_id = ?",
                    )?;
                    let mut st = store.conn.prepare_cached(&sql)?;
                    let rows = st.query_map([id], |r| r.get::<_, String>(0))?;
                    for r in rows {
                        push_genre_tokens(&r?, &mut tokens, &mut seen);
                    }
                }
            }
            (_, Kind::Episode) => {}
        }
    }
    Ok(tokens)
}

async fn trakt_seed_id(
    store: &Store,
    clients: &Clients,
    item: &ItemRef,
) -> Result<Option<String>> {
    let mut ids = lookup_ids(store, item)?;
    if ids.imdb.is_none() && item.source == Source::Trex && item.kind == Kind::Show {
        ids.imdb = trex_imdb(store, "show", &item.id);
    }
    if let Some(imdb) = clean_id(ids.imdb.as_deref()) {
        return Ok(Some(imdb.to_string()));
    }
    let Some(tmdb) = clean_id(ids.tmdb.as_deref()) else {
        return Ok(None);
    };
    let key = format!("tmdb2trakt:{}:{tmdb}", item.kind.as_str());
    let cached = store.trakt_get(&key)?;
    let fresh_now = now();
    if let Some((fetched, ref data)) = cached {
        if fresh_now - fetched < TRAKT_RELATED_TTL {
            let trimmed = data.trim();
            return Ok((!trimmed.is_empty()).then(|| trimmed.to_string()));
        }
    }
    if let Some(trakt) = &clients.trakt {
        match trakt.by_tmdb(item.kind, tmdb).await {
            Ok(Some(t)) => {
                let resolved_id = t
                    .ids
                    .trakt
                    .map(|n| n.to_string())
                    .or_else(|| {
                        t.ids
                            .imdb
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                    })
                    .or_else(|| {
                        t.ids
                            .slug
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                    });
                let _ = store.trakt_put(&key, resolved_id.as_deref().unwrap_or(""));
                return Ok(resolved_id);
            }
            Ok(None) => {
                let _ = store.trakt_put(&key, "");
                return Ok(None);
            }
            Err(_) => {
                // Swallow network errors cleanly; fall back to stale cache if present.
            }
        }
    }
    Ok(cached
        .map(|(_, d)| d.trim().to_string())
        .filter(|s| !s.is_empty()))
}

fn resolved_meets_quality_floor(store: &Store, item: &ItemRef) -> Result<bool> {
    let row: Option<(String, Option<f64>)> = match (item.source, item.kind) {
        (Source::Jellyfin, Kind::Movie | Kind::Show) => store
            .conn
            .prepare_cached("SELECT poster, rating FROM jellyfin_items WHERE id = ?")?
            .query_row([&item.id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?,
        (Source::Trex, Kind::Movie) => match item.id.parse::<i64>() {
            Ok(id) => store
                .conn
                .prepare_cached(
                    &store.g("SELECT icon, rating FROM trex_movies WHERE stream_id = ?")?,
                )?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?,
            Err(_) => None,
        },
        (Source::Trex, Kind::Show) => match item.id.parse::<i64>() {
            Ok(id) => store
                .conn
                .prepare_cached(
                    &store.g("SELECT cover, rating FROM trex_series WHERE series_id = ?")?,
                )?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?,
            Err(_) => None,
        },
        (_, Kind::Episode) => None,
    };
    Ok(row.is_some_and(|(poster, rating)| !poster.is_empty() && rating.is_none_or(|x| x < 9.9)))
}

async fn trakt_related_for_seed(
    store: &Store,
    clients: &Clients,
    item: &ItemRef,
) -> Result<Vec<ItemRef>> {
    let Some(trakt_id) = trakt_seed_id(store, clients, item).await? else {
        return Ok(Vec::new());
    };
    let rel_key = format!("related:{}:{trakt_id}", item.kind.as_str());
    let cached = store.trakt_get(&rel_key)?;
    let fresh_now = now();
    let titles: Vec<TraktTitle> = if let Some((fetched, ref data)) = cached {
        if fresh_now - fetched < TRAKT_RELATED_TTL {
            serde_json::from_str(data).unwrap_or_default()
        } else if let Some(trakt) = &clients.trakt {
            match trakt.related(item.kind, &trakt_id, 20).await {
                Ok(list) => {
                    if let Ok(s) = serde_json::to_string(&list) {
                        let _ = store.trakt_put(&rel_key, &s);
                    }
                    list
                }
                Err(_) => serde_json::from_str(data).unwrap_or_default(),
            }
        } else {
            serde_json::from_str(data).unwrap_or_default()
        }
    } else if let Some(trakt) = &clients.trakt {
        match trakt.related(item.kind, &trakt_id, 20).await {
            Ok(list) => {
                if let Ok(s) = serde_json::to_string(&list) {
                    let _ = store.trakt_put(&rel_key, &s);
                }
                list
            }
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };

    let resolved = resolve(store, item.kind, &titles)?;
    let mut out = Vec::new();
    for r in resolved {
        if r.item.source == Source::Trex && r.pref >= 2 {
            continue;
        }
        if resolved_meets_quality_floor(store, &r.item)? {
            out.push(r.item);
        }
    }
    Ok(out)
}

fn local_genre_fallback(
    store: &Store,
    tokens: &[String],
    profile: ProfileId,
    day: i64,
    blocked_keys: &HashSet<String>,
    seen_keys: &mut HashSet<String>,
) -> Result<Vec<ProfileCand>> {
    if tokens.is_empty() {
        return Ok(Vec::new());
    }
    let term_refs: Vec<&str> = tokens.iter().map(String::as_str).collect();
    let mut cands = Vec::new();

    // Jellyfin items
    {
        let mut sql = String::from(
            "SELECT id, kind, title, mkey, year, tmdb, imdb
             FROM jellyfin_items
             WHERE kind IN ('movie', 'show')
               AND poster != ''
               AND rating >= 6.8 AND rating < 9.9
               AND ",
        );
        let mut args = Vec::new();
        append_term_ors(&mut sql, &mut args, "genres", &term_refs);
        let mut st = store.conn.prepare(&sql)?;
        let rows = st.query_map(rusqlite::params_from_iter(args), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<i32>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
            ))
        })?;
        for r in rows {
            let (id, kind_s, title, mkey, year, tmdb, imdb) = r?;
            let kind = if kind_s == "show" {
                Kind::Show
            } else {
                Kind::Movie
            };
            push_profile_cand(
                &mut cands,
                seen_keys,
                blocked_keys,
                ItemRef::jf(kind, id),
                tmdb.as_deref(),
                imdb.as_deref(),
                &mkey,
                year,
                &title,
            );
        }
    }

    // Trex movies
    {
        let mut sql = String::from(
            "SELECT m.stream_id, m.title, m.mkey, m.year, m.tmdb
             FROM trex_movies m
             WHERE m.canon = 1 AND m.pref < 2 AND m.icon != ''
               AND m.rating >= 6.8 AND m.rating < 9.9
               AND EXISTS (SELECT 1 FROM trex_movie_cat mc
                           JOIN trex_categories c ON c.kind = 'movie' AND c.id = mc.cat_id
                           WHERE mc.stream_id = m.stream_id AND ",
        );
        let mut args = Vec::new();
        append_term_ors(&mut sql, &mut args, "c.name", &term_refs);
        sql.push(')');
        let mut st = store.conn.prepare(&store.g(&sql)?)?;
        let rows = st.query_map(rusqlite::params_from_iter(args), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<i32>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })?;
        for r in rows {
            let (id, title, mkey, year, tmdb) = r?;
            push_profile_cand(
                &mut cands,
                seen_keys,
                blocked_keys,
                ItemRef::trex(Kind::Movie, id.to_string()),
                tmdb.as_deref(),
                None,
                &mkey,
                year,
                &title,
            );
        }
    }

    // Trex shows
    {
        let mut sql = String::from(
            "SELECT s.series_id, s.title, s.mkey, s.year, s.tmdb
             FROM trex_series s
             WHERE s.canon = 1 AND s.pref < 2 AND s.cover != ''
               AND s.rating >= 6.8 AND s.rating < 9.9
               AND (",
        );
        let mut args = Vec::new();
        append_term_ors(&mut sql, &mut args, "s.genre", &term_refs);
        sql.push_str(
            " OR EXISTS (SELECT 1 FROM trex_series_cat sc
                         JOIN trex_categories c ON c.kind = 'show' AND c.id = sc.cat_id
                         WHERE sc.series_id = s.series_id AND ",
        );
        append_term_ors(&mut sql, &mut args, "c.name", &term_refs);
        sql.push_str("))");
        let mut st = store.conn.prepare(&store.g(&sql)?)?;
        let rows = st.query_map(rusqlite::params_from_iter(args), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<i32>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })?;
        for r in rows {
            let (id, title, mkey, year, tmdb) = r?;
            push_profile_cand(
                &mut cands,
                seen_keys,
                blocked_keys,
                ItemRef::trex(Kind::Show, id.to_string()),
                tmdb.as_deref(),
                None,
                &mkey,
                year,
                &title,
            );
        }
    }

    cands.sort_by_key(|c| day_hash(day, profile.0 as u64 + 100, &c.tkey));
    Ok(cands)
}

/// Per-profile taste recommendations built from up to 3 deterministically rotated seeds
/// from `profile`'s `watch_history` and `my_list`: Trakt `/related` items first (cached 7
/// days), followed by local genre/category matches (`rating >= 6.8 AND rating < 9.9`),
/// excluding watched, `my_list`, and `exclude_tkeys` items, demoting 21-day impressions,
/// and trimmed to 8 or 16 cards via [`trim8`].
pub async fn profile_picks(
    store: &Store,
    clients: &Clients,
    profile: ProfileId,
    day: i64,
    exclude_tkeys: &HashSet<String>,
) -> Result<Vec<ItemRef>> {
    let (mut seeds, my_list_keys) = profile_seeds_and_mylist_keys(store, profile)?;
    if seeds.is_empty() {
        return Ok(Vec::new());
    }

    let mut blocked_keys = store.profile_watched_keys(profile)?;
    blocked_keys.extend(my_list_keys);
    blocked_keys.extend(exclude_tkeys.iter().cloned());
    for s in &seeds {
        blocked_keys.extend(s.all_keys.iter().cloned());
    }

    seeds.sort_by_key(|s| day_hash(day, profile.0 as u64, &s.tkey));
    seeds.truncate(3);

    let mut per_seed_related = Vec::with_capacity(seeds.len());
    for s in &seeds {
        per_seed_related.push(
            trakt_related_for_seed(store, clients, &s.item)
                .await?
                .into_iter(),
        );
    }

    let mut seen_keys = HashSet::new();
    let mut cands = Vec::new();
    loop {
        let mut progressed = false;
        for iter in &mut per_seed_related {
            for item in iter.by_ref() {
                progressed = true;
                let (tkey, all_keys) = item_keys(store, &item);
                if !all_keys.is_disjoint(&blocked_keys) || !all_keys.is_disjoint(&seen_keys) {
                    continue;
                }
                seen_keys.extend(all_keys.iter().cloned());
                cands.push(ProfileCand {
                    item,
                    tkey,
                    all_keys,
                });
                break;
            }
        }
        if !progressed {
            break;
        }
    }

    let genre_tokens = collect_seed_genres(store, &seeds)?;
    let local = local_genre_fallback(
        store,
        &genre_tokens,
        profile,
        day,
        &blocked_keys,
        &mut seen_keys,
    )?;
    cands.extend(local);

    let last_seen = store.last_impression_days(
        &[0, profile.0],
        &["discovery", "profile_picks"],
        day - DISCOVERY_COOLDOWN_DAYS,
        day,
    )?;
    let cooled = apply_cooldown(cands, &last_seen, |c| {
        c.all_keys
            .iter()
            .filter(|k| last_seen.contains_key(*k))
            .max_by_key(|k| last_seen.get(*k).copied())
            .cloned()
            .unwrap_or_else(|| c.tkey.clone())
    });

    let items: Vec<ItemRef> = cooled.into_iter().map(|c| c.item).collect();
    Ok(trim8(items))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::write::{JellyfinItemRow, TrexCatalogue, TrexMovieRow};

    #[test]
    fn canonical_tkey_prefers_tmdb_then_mkey_year() {
        assert_eq!(
            canonical_tkey(Some("550"), "fight club", Some(1999)),
            "tmdb:550"
        );
        assert_eq!(
            canonical_tkey(Some("0"), "fight club", Some(1999)),
            "m:fight club|1999"
        );
        assert_eq!(
            canonical_tkey(Some(""), "fight club", Some(1999)),
            "m:fight club|1999"
        );
        assert_eq!(canonical_tkey(None, "matrix", None), "m:matrix|");
    }

    #[test]
    fn item_keys_collects_all_identifiers_and_ref() {
        let mut s = Store::open_in_memory().unwrap();
        s.replace_jellyfin_library(
            &[JellyfinItemRow {
                id: "jm1".into(),
                kind: "movie".into(),
                title: "The Matrix".into(),
                sort_name: "Matrix".into(),
                year: Some(1999),
                imdb: Some("tt0133093".into()),
                tmdb: Some("603".into()),
                ..Default::default()
            }],
            &[],
        )
        .unwrap();
        let mut cat = TrexCatalogue::default();
        cat.movies.push(TrexMovieRow {
            stream_id: 42,
            title: "The Matrix".into(),
            year: Some(1999),
            tmdb: Some("603".into()),
            ..Default::default()
        });
        s.replace_trex_catalogue(&cat).unwrap();
        s.put_trex_details(
            "movie",
            "42",
            &serde_json::json!({ "imdb_id": "tt0133093" }),
            None,
        )
        .unwrap();

        let (jf_primary, jf_all) = item_keys(&s, &ItemRef::jf(Kind::Movie, "jm1"));
        assert_eq!(jf_primary, "tmdb:603");
        assert!(jf_all.contains("tmdb:603"));
        assert!(jf_all.contains("imdb:tt0133093"));
        assert!(jf_all.contains("m:matrix|1999"));
        assert!(jf_all.contains("ref:jf:movie:jm1"));

        let (tx_primary, tx_all) = item_keys(&s, &ItemRef::trex(Kind::Movie, "42"));
        assert_eq!(tx_primary, "tmdb:603");
        assert!(tx_all.contains("tmdb:603"));
        assert!(tx_all.contains("imdb:tt0133093"));
        assert!(tx_all.contains("m:matrix|1999"));
        assert!(tx_all.contains("ref:trex:movie:42"));

        let (missing_primary, missing_all) = item_keys(&s, &ItemRef::trex(Kind::Movie, "9999"));
        assert_eq!(missing_primary, "ref:trex:movie:9999");
        assert_eq!(
            missing_all,
            HashSet::from(["ref:trex:movie:9999".to_string()])
        );
    }
}
