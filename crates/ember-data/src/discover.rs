//! Canonical title keys, deterministic daily hashing, and discovery helpers.

use crate::model::{ItemRef, Kind, Source};
use crate::store::Store;
use crate::text::match_key;
use rusqlite::OptionalExtension;
use std::collections::HashSet;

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
