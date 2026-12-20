//! Housekeeping run by the sync thread: which cached art files the database can still point
//! at, purging cache tables, and shrinking the WAL.

use super::{now, Result, Store};
use crate::text::tmdb_size;
use std::collections::HashSet;

/// Cache rows (provider details, MDBList, Trakt) older than this are deleted after a full
/// sync. Their TTL is 7 days, so these are rows nothing asked for in weeks.
pub const PURGE_AFTER: i64 = 30 * 86400;
/// `journal_size_limit`: the WAL is truncated back to this after a checkpoint.
pub const WAL_LIMIT: i64 = 16 * 1024 * 1024;
/// The sized variants the read side asks for (`tmdb_size`), besides the URL itself.
const SIZES: [&str; 4] = ["w185", "w342", "w780", "w1280"];

/// What [`Store::purge_caches`] removed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Purged {
    pub details: usize,
    pub mdblist: usize,
    pub trakt: usize,
    pub usage: usize,
    /// Trex episode rows of shows gone from the catalogue.
    pub episodes: usize,
    pub impressions: usize,
}

impl Store {
    /// Art cache file stems (see [`crate::art::stem`]) of every image URL a current row can
    /// hand the UI: Jellyfin items and episodes, the live Trex generation, its episodes, Live
    /// TV channels, and the MDBList / Trakt art in the caches. Each URL counts with the sized
    /// variants the read side builds from it.
    pub fn art_refs(&self) -> Result<HashSet<String>> {
        let mut out = HashSet::new();
        let mut add = |u: &str| {
            let u = u.trim();
            if !(u.starts_with("http://") || u.starts_with("https://")) {
                return;
            }
            out.insert(crate::art::stem(u));
            for s in SIZES {
                let v = tmdb_size(u, s);
                if v != u && !v.is_empty() {
                    out.insert(crate::art::stem(&v));
                }
            }
        };
        let queries = [
            "SELECT poster FROM jellyfin_items UNION ALL SELECT backdrop FROM jellyfin_items
             UNION ALL SELECT logo FROM jellyfin_items",
            "SELECT thumb FROM jellyfin_episodes",
            "SELECT icon FROM trex_movies",
            "SELECT cover FROM trex_series UNION ALL SELECT backdrop FROM trex_series",
            "SELECT thumb FROM trex_episodes",
            "SELECT icon FROM live_channels",
            "SELECT data FROM trakt_cache WHERE k LIKE 'logo:%'",
            "SELECT json_extract(data, '$.backdrop') FROM mdblist_cache WHERE status=200
             UNION ALL SELECT json_extract(data, '$.poster') FROM mdblist_cache WHERE status=200",
        ];
        for q in queries {
            let sql = self.g(q)?;
            let mut st = self.conn.prepare(&sql)?;
            let rows = st.query_map([], |r| r.get::<_, Option<String>>(0))?;
            for u in rows.flatten().flatten() {
                add(&u);
            }
        }
        // Jellyfin people photos and Trakt headshots go through the UI's own cache, but a
        // provider's backdrop list in the details cache can reach the sync cache.
        let mut st = self.conn.prepare("SELECT data FROM trex_details_cache")?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?;
        for d in rows.flatten() {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&d) {
                for k in ["backdrop_path", "cover_big", "movie_image", "cover"] {
                    match v.get(k) {
                        Some(serde_json::Value::String(s)) => add(s),
                        Some(serde_json::Value::Array(a)) => {
                            for s in a.iter().filter_map(|x| x.as_str()) {
                                add(s);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(out)
    }

    /// Deletes cache rows nothing has refreshed in [`PURGE_AFTER`]: provider details (also
    /// any for titles no longer in the live Trex generation), MDBList and Trakt lookups, and
    /// MDBList's daily counters older than 31 days. Trex episodes go by catalogue membership,
    /// never by age: those of a show no longer in the live generation, unless the watch history
    /// still points at the show (Continue Watching and its next episode need them).
    pub fn purge_caches(&self) -> Result<Purged> {
        let old = now() - PURGE_AFTER;
        let c = &self.conn;
        let details = c.execute(
            &self.g(
                "DELETE FROM trex_details_cache WHERE fetched < ?1
                 OR (kind='movie' AND CAST(id AS INTEGER) NOT IN (SELECT stream_id FROM trex_movies))
                 OR (kind='show' AND CAST(id AS INTEGER) NOT IN (SELECT series_id FROM trex_series))",
            )?,
            [old],
        )?;
        let mdblist = c.execute("DELETE FROM mdblist_cache WHERE fetched < ?1", [old])?;
        let trakt = c.execute("DELETE FROM trakt_cache WHERE fetched < ?1", [old])?;
        let (y, m, d) = crate::text::civil_from_days((now() - 31 * 86400) / 86400);
        let usage = c.execute(
            "DELETE FROM mdblist_usage WHERE day < ?1",
            [format!("{y:04}-{m:02}-{d:02}")],
        )?;
        let episodes = c.execute(
            &self.g(
                "DELETE FROM trex_episodes WHERE series_id NOT IN (SELECT series_id FROM trex_series)
                 AND series_id NOT IN (SELECT CAST(series_id AS INTEGER) FROM watch_history
                                       WHERE source='trex' AND kind='episode' AND series_id != '')",
            )?,
            [],
        )?;
        let cutoff_day = crate::rows::local_day(now()) - 60;
        let impressions = c.execute("DELETE FROM home_impressions WHERE day < ?1", [cutoff_day])?
            + c.execute("DELETE FROM theme_history WHERE day < ?1", [cutoff_day])?;
        Ok(Purged {
            details,
            mdblist,
            trakt,
            usage,
            episodes,
            impressions,
        })
    }

    /// Checkpoints the whole WAL and truncates the file (`wal_checkpoint(TRUNCATE)`), so a
    /// catalogue swap does not leave a WAL of tens of MB behind for good. Falls back to a
    /// passive checkpoint while a reader holds an old snapshot. Returns `(busy, wal frames,
    /// checkpointed frames)` of the attempt.
    pub fn checkpoint_truncate(&self) -> Result<(i64, i64, i64)> {
        let r: (i64, i64, i64) =
            self.conn
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
        if r.0 != 0 {
            self.checkpoint()?;
        }
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn purges_old_cache_rows_only() {
        let s = Store::open_in_memory().unwrap();
        let old = now() - PURGE_AFTER - 10;
        s.trakt_put_at("people:a", "[]", old).unwrap();
        s.trakt_put("people:b", "[]").unwrap();
        s.conn
            .execute_batch(&format!(
                "INSERT INTO mdblist_cache VALUES('movie:imdb:tt1', {old}, 200, '{{}}');
                 INSERT INTO mdblist_cache VALUES('movie:imdb:tt2', {}, 200, '{{}}');
                 INSERT INTO mdblist_usage VALUES('2000-01-01', 5);
                 INSERT INTO mdblist_usage VALUES('2999-01-01', 5);",
                now()
            ))
            .unwrap();
        // A details row for a title the live generation does not have.
        s.conn
            .execute(
                "INSERT INTO trex_details_cache VALUES('movie', '999', ?1, '{}')",
                [now()],
            )
            .unwrap();
        let p = s.purge_caches().unwrap();
        assert_eq!(
            p,
            Purged {
                details: 1,
                mdblist: 1,
                trakt: 1,
                usage: 1,
                episodes: 0,
                impressions: 0,
            }
        );
        assert!(s.trakt_get("people:b").unwrap().is_some());
        assert_eq!(s.purge_caches().unwrap(), Purged::default());
    }

    #[test]
    fn purges_episodes_of_shows_gone_from_the_catalogue() {
        let mut s = Store::open_in_memory().unwrap();
        let show = |id: i64| crate::store::write::TrexSeriesRow {
            series_id: id,
            title: format!("S{id}"),
            norm: format!("s{id}"),
            mkey: format!("s{id}"),
            ..Default::default()
        };
        // Show 1 stays in the catalogue (its details row is old); 2 and 3 left it.
        let cat = crate::store::write::TrexCatalogue {
            series: vec![show(1)],
            ..Default::default()
        };
        s.replace_trex_catalogue(&cat).unwrap();
        let ep = |id: &str| crate::store::write::TrexEpisodeRow {
            id: id.into(),
            season: 1,
            episode: 1,
            ..Default::default()
        };
        for (sid, eid) in [("1", "e1"), ("2", "e2"), ("3", "e3")] {
            s.put_trex_details("show", sid, &serde_json::json!({}), Some(&[ep(eid)]))
                .unwrap();
        }
        s.conn
            .execute(
                "UPDATE trex_details_cache SET fetched = ?1 WHERE id = '1'",
                [now() - PURGE_AFTER - 10],
            )
            .unwrap();
        // Show 3 is in a (non-default) profile's Trex history; a Jellyfin record whose series
        // id happens to read "2" keeps nothing.
        let kids = s.create_profile("Kids", 1).unwrap().id;
        let e3 = crate::model::ItemRef::trex(crate::model::Kind::Episode, "e3");
        s.record_progress(kids, &e3, 60, 1200).unwrap();
        s.conn
            .execute(
                "INSERT INTO watch_history(profile, source, kind, id, series_id, pos, total, updated)
                 VALUES(1, 'jf', 'episode', 'jfe', '2', 60, 1200, 1)",
                [],
            )
            .unwrap();
        let p = s.purge_caches().unwrap();
        assert_eq!(p.episodes, 1);
        let left: Vec<String> = s
            .conn
            .prepare("SELECT id FROM trex_episodes ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(left, ["e1", "e3"]);
    }

    #[test]
    fn art_refs_cover_sized_variants() {
        let mut s = Store::open_in_memory().unwrap();
        let row = crate::store::write::JellyfinItemRow {
            id: "j".into(),
            kind: "movie".into(),
            title: "T".into(),
            sort_name: "t".into(),
            poster: "http://jf/Items/j/Images/Primary".into(),
            ..Default::default()
        };
        s.replace_jellyfin_library(&[row], &[]).unwrap();
        s.trakt_put("logo:trex:movie:1", "https://media.trakt.tv/m/logo.webp")
            .unwrap();
        s.conn
            .execute(
                "INSERT INTO mdblist_cache VALUES('movie:imdb:tt1', ?1, 200, ?2)",
                rusqlite::params![
                    now(),
                    r#"{"backdrop":"https://image.tmdb.org/t/p/original/b.jpg"}"#
                ],
            )
            .unwrap();
        let r = s.art_refs().unwrap();
        assert!(r.contains(&crate::art::stem("http://jf/Items/j/Images/Primary")));
        assert!(r.contains(&crate::art::stem("https://media.trakt.tv/m/logo.webp")));
        assert!(r.contains(&crate::art::stem("https://image.tmdb.org/t/p/w1280/b.jpg")));
        assert!(!r.contains(&crate::art::stem("http://nothing/x.jpg")));
    }

    #[test]
    fn truncate_checkpoint_runs() {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(&d.path().join("e.db")).unwrap();
        s.trakt_put("k", "v").unwrap();
        let (busy, _, _) = s.checkpoint_truncate().unwrap();
        assert_eq!(busy, 0);
        let wal = d.path().join("e.db-wal");
        assert_eq!(std::fs::metadata(wal).map(|m| m.len()).unwrap_or(0), 0);
    }
}
