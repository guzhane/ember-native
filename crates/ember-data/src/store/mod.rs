//! The single local SQLite database, `ember.db` (SPEC §6).
//!
//! One [`Store`] per thread: the UI keeps one for reads and its own small mutations (watch
//! history, My List), the sync thread opens another for bulk writes. WAL mode lets the UI read
//! the last committed snapshot while sync writes, and sync applies each batch in one short
//! transaction after its network fetches, so UI reads never wait behind a download.

mod epg;
mod maint;
mod profiles;
mod read;
pub(crate) mod schema;
mod search;
mod user;
pub mod write;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use maint::{Purged, PURGE_AFTER};
pub use profiles::{
    normalize_profile_name, valid_pin, ProfileError, PROFILE_COLORS, PROFILE_NAME_MAX,
};
pub use rusqlite::Error as StoreError;
pub type Result<T> = std::result::Result<T, StoreError>;

/// Details and ratings older than this are refetched (provider info, MDBList).
pub const DETAILS_TTL: i64 = 7 * 86400;

/// The database was written by a newer ember (its `user_version` is past this build's
/// migrations). Returned by [`Store::open`] inside [`StoreError::ToSqlConversionFailure`];
/// see [`SchemaTooNew::of`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchemaTooNew {
    /// The database's schema version.
    pub db: i64,
    /// The newest version this build knows.
    pub known: i64,
}

impl SchemaTooNew {
    /// The `SchemaTooNew` inside a store error, if that is what it is.
    pub fn of(e: &StoreError) -> Option<&SchemaTooNew> {
        match e {
            StoreError::ToSqlConversionFailure(b) => b.downcast_ref(),
            _ => None,
        }
    }
}

impl std::fmt::Display for SchemaTooNew {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ember.db schema version {} is newer than this build supports ({}); update ember",
            self.db, self.known
        )
    }
}

impl std::error::Error for SchemaTooNew {}

/// Handle on `ember.db`. Not `Sync`: open one per thread.
pub struct Store {
    pub(crate) conn: Connection,
    art_dir: Option<PathBuf>,
    picon_dir: Option<PathBuf>,
    /// In-memory Trex search index (see `search.rs`), built on first use.
    search: std::cell::RefCell<Option<search::Index>>,
    /// In-memory guide for now/next (see `epg.rs`), rebuilt when the guide or the channel
    /// list changes.
    guide: std::cell::RefCell<Option<epg::Guide>>,
}

fn busy(attempt: i32) -> bool {
    std::thread::sleep(Duration::from_millis(1));
    attempt < 10_000
}

/// Current unix time in seconds.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl Store {
    /// Opens (creating if needed) the database at `path` and migrates it.
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        Store::init(conn)
    }

    /// A private in-memory database (tests, benchmarks).
    pub fn open_in_memory() -> Result<Store> {
        Store::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Store> {
        // Retry every millisecond (SQLite's default handler backs off to 100 ms sleeps and keeps
        // missing the short gaps between sync's catalogue chunks), for up to ~10 s.
        conn.busy_handler(Some(busy))?;
        // No auto-checkpoints: the connection whose commit crosses the threshold would copy the
        // whole WAL into the database and fsync it, on whatever thread it runs; on the Pi's SD
        // card after a catalogue sync that is seconds, and it landed on the UI's small writes.
        // The sync thread checkpoints instead (Store::checkpoint, passive: blocks nobody).
        let _: i64 = conn.query_row("PRAGMA wal_autocheckpoint=0", [], |r| r.get(0))?;
        // journal_mode returns a row, so it can't go through execute_batch on every build.
        let _: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        // Without a limit SQLite reuses the WAL file but never shrinks it after a big write.
        let _: i64 = conn.query_row(
            &format!("PRAGMA journal_size_limit={}", maint::WAL_LIMIT),
            [],
            |r| r.get(0),
        )?;
        conn.execute_batch(
            "PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-8000;",
        )?;
        let mut store = Store {
            conn,
            art_dir: None,
            picon_dir: None,
            search: Default::default(),
            guide: Default::default(),
        };
        store.migrate()?;
        Ok(store)
    }

    /// Where downloaded art lives; cached images are returned as local paths when present.
    pub fn with_art_dir(mut self, dir: impl Into<PathBuf>) -> Store {
        self.art_dir = Some(dir.into());
        self
    }

    /// Directory of `<channel_key>.png` picons for Live TV.
    pub fn with_picon_dir(mut self, dir: impl Into<PathBuf>) -> Store {
        let dir: PathBuf = dir.into();
        self.picon_dir = (!dir.as_os_str().is_empty()).then_some(dir);
        self
    }

    fn migrate(&mut self) -> Result<()> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let known = schema::migrations().len() as i64;
        if version > known {
            // Another (newer) ember binary shares this database: don't guess at its schema.
            return Err(StoreError::ToSqlConversionFailure(Box::new(SchemaTooNew {
                db: version,
                known,
            })));
        }
        for (i, sql) in schema::migrations()
            .iter()
            .enumerate()
            .skip(version.max(0) as usize)
        {
            let tx = self.conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
            tx.commit()?;
        }
        Ok(())
    }

    /// Copies committed WAL pages into the database without blocking readers or writers
    /// (`PRAGMA wal_checkpoint(PASSIVE)`). The sync thread calls this after its writes; the
    /// UI never needs to.
    pub fn checkpoint(&self) -> Result<()> {
        self.conn
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(()))
    }

    /// Schema version (`PRAGMA user_version`).
    pub fn schema_version(&self) -> Result<i64> {
        self.conn.query_row("PRAGMA user_version", [], |r| r.get(0))
    }

    /// A value from the `meta` table (`last_full_sync`, `epg_sync`, …).
    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.conn
            .query_row("SELECT value FROM meta WHERE key=?", [key], |r| r.get(0))
            .optional()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES(?, ?)",
            [key, value],
        )?;
        Ok(())
    }

    /// The live catalogue generation (`a` or `b`, see [`schema::GENERATIONS`]).
    pub(crate) fn trex_gen(&self) -> Result<String> {
        Ok(self
            .meta("trex_gen")?
            .filter(|g| schema::GENERATIONS.contains(&g.as_str()))
            .unwrap_or_else(|| "a".into()))
    }

    /// `sql` with catalogue table names pointed at the live generation.
    pub(crate) fn g(&self, sql: &str) -> Result<String> {
        Ok(schema::gen_names(sql, &self.trex_gen()?))
    }

    /// Unix time of the last successful full sync, if any (Settings → System Info).
    pub fn last_sync(&self) -> Result<Option<i64>> {
        Ok(self.meta("last_full_sync")?.and_then(|v| v.parse().ok()))
    }

    /// Local cached copy of `url` when the art cache has it, else the URL itself.
    pub(crate) fn art(&self, url: &str) -> String {
        if url.is_empty() {
            return String::new();
        }
        if let Some(dir) = &self.art_dir {
            if let Some(p) = crate::art::find(dir, url) {
                return p.to_string_lossy().into_owned();
            }
        }
        url.to_string()
    }

    pub(crate) fn picon(&self, ckey: &str) -> Option<String> {
        let p = self.picon_dir.as_ref()?.join(format!("{ckey}.png"));
        p.exists().then(|| p.to_string_lossy().into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_once_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ember.db");
        {
            let s = Store::open(&p).unwrap();
            assert_eq!(
                s.schema_version().unwrap(),
                schema::migrations().len() as i64
            );
            s.set_meta("k", "v").unwrap();
        }
        let s = Store::open(&p).unwrap();
        assert_eq!(s.meta("k").unwrap().as_deref(), Some("v"));
        let mode: String = s
            .conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
    }

    /// A database at schema v4 (before profiles), as an older build left it.
    fn v4_db(path: &Path, seed: &str) {
        let conn = Connection::open(path).unwrap();
        for (i, sql) in schema::migrations()[..4].iter().enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.execute_batch(&format!("PRAGMA user_version = {}", i + 1))
                .unwrap();
        }
        conn.execute_batch(seed).unwrap();
    }

    /// A Pi database that ran home-page-more-dynamic's v5 (spotlight_history, no IF NOT EXISTS)
    /// must still get the profiles migration, keeping its user state and spotlight rows.
    #[test]
    fn spotlight_v5_database_gets_profiles() {
        use crate::model::ProfileId;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ember.db");
        v4_db(
            &p,
            "CREATE TABLE spotlight_history(day INTEGER NOT NULL, source TEXT NOT NULL,
               kind TEXT NOT NULL, id TEXT NOT NULL, PRIMARY KEY(day, source, kind, id));
             CREATE INDEX spot_hist_day ON spotlight_history(day);
             INSERT INTO spotlight_history VALUES(1, 'jf', 'movie', 'jm1');
             INSERT INTO watch_history(kind, id, series_id, season, episode, pos, total, finished, updated)
               VALUES('movie', '3', '', 0, 0, 600, 6000, 0, 100);
             INSERT INTO my_list(source, kind, id, title, poster, year, added)
               VALUES('trex', 'show', '10', 'Dark', 'p.jpg', NULL, 20);
             PRAGMA user_version = 5;",
        );
        let s = Store::open(&p).unwrap();
        assert_eq!(s.schema_version().unwrap(), 8);
        assert_eq!(s.profiles().unwrap()[0].id, ProfileId::DEFAULT);
        assert_eq!(count(&s, "SELECT count(*) FROM spotlight_history"), 1);
        assert_eq!(count(&s, "SELECT count(*) FROM watch_history WHERE profile = 1"), 1);
        assert_eq!(count(&s, "SELECT count(*) FROM my_list WHERE profile = 1"), 1);
    }

    fn count(s: &Store, sql: &str) -> i64 {
        s.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn v4_to_v6_moves_user_state_to_profile_1() {
        use crate::model::{ItemRef, Kind, ProfileId};
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ember.db");
        v4_db(
            &p,
            "INSERT INTO watch_history(kind, id, series_id, season, episode, pos, total, finished, updated) VALUES
               ('movie', '3', '', 0, 0, 600, 6000, 0, 100),
               ('episode', '101', '10', 1, 1, 2900, 3000, 1, 200);
             INSERT INTO jellyfin_items(id, kind, title, sort_name, mkey, runtime_secs, played, position_secs, last_played) VALUES
               ('jm1', 'movie', 'Watched', 'Watched', 'watched', 6000, 1, 0, 300),
               ('jm2', 'movie', 'Halfway', 'Halfway', 'halfway', 6000, 0, 1200, 400),
               ('jm3', 'movie', 'Barely', 'Barely', 'barely', 6000, 0, 20, 450),
               ('jm4', 'movie', 'Fresh', 'Fresh', 'fresh', 6000, 0, 0, 0),
               ('js1', 'show', 'Show', 'Show', 'show', 0, 1, 900, 999);
             INSERT INTO jellyfin_episodes(id, series_id, series_name, season, episode, runtime_secs, played, position_secs, last_played) VALUES
               ('je1', 'js1', 'Show', 1, 1, 3000, 1, 0, 500),
               ('je2', 'js1', 'Show', 1, 2, 3000, 0, 600, 600),
               ('je3', 'js1', 'Show', 1, 3, 3000, 0, 0, 0),
               ('je0', 'js1', 'Show', 0, 1, 3000, 1, 0, 50);
             INSERT INTO jellyfin_continue(item_id, kind, last_played) VALUES('jm4', 'movie', 1);
             INSERT INTO my_list(source, kind, id, title, poster, year, added) VALUES
               ('jf', 'movie', 'jm1', 'Watched', '', 2020, 10),
               ('trex', 'show', '10', 'Dark', 'p.jpg', NULL, 20);",
        );
        let s = Store::open(&p).unwrap();
        assert_eq!(s.schema_version().unwrap(), 8);
        let profiles = s.profiles().unwrap();
        assert_eq!(profiles.len(), 2);
        assert_eq!(
            (
                profiles[0].id,
                profiles[0].name.as_str(),
                profiles[0].has_pin,
                profiles[0].subtitle_lang,
            ),
            (ProfileId::DEFAULT, "Han", false, crate::model::SubtitleLang::En)
        );
        assert_eq!(
            (
                profiles[1].id,
                profiles[1].name.as_str(),
                profiles[1].has_pin,
                profiles[1].subtitle_lang,
            ),
            (ProfileId(2), "Nur", false, crate::model::SubtitleLang::Tr)
        );
        type Row = (
            i64,
            String,
            String,
            String,
            String,
            i32,
            i32,
            i64,
            i64,
            bool,
            i64,
        );
        let rows: Vec<Row> = s
            .conn
            .prepare(
                "SELECT profile, source, kind, id, series_id, season, episode, pos, total, finished, updated
                 FROM watch_history ORDER BY source, kind, id",
            )
            .unwrap()
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                ))
            })
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        let row = |src: &str,
                   kind: &str,
                   id: &str,
                   sid: &str,
                   se: (i32, i32),
                   pt: (i64, i64),
                   f: bool,
                   u: i64|
         -> Row {
            (
                1,
                src.into(),
                kind.into(),
                id.into(),
                sid.into(),
                se.0,
                se.1,
                pt.0,
                pt.1,
                f,
                u,
            )
        };
        assert_eq!(
            rows,
            vec![
                row("jf", "episode", "je0", "js1", (0, 1), (0, 3000), true, 50),
                row("jf", "episode", "je1", "js1", (1, 1), (0, 3000), true, 500),
                row(
                    "jf",
                    "episode",
                    "je2",
                    "js1",
                    (1, 2),
                    (600, 3000),
                    false,
                    600
                ),
                row("jf", "movie", "jm1", "", (0, 0), (0, 6000), true, 300),
                row("jf", "movie", "jm2", "", (0, 0), (1200, 6000), false, 400),
                row(
                    "trex",
                    "episode",
                    "101",
                    "10",
                    (1, 1),
                    (2900, 3000),
                    true,
                    200
                ),
                row("trex", "movie", "3", "", (0, 0), (600, 6000), false, 100),
            ]
        );
        assert_eq!(
            count(&s, "SELECT COUNT(*) FROM my_list WHERE profile = 1"),
            2
        );
        assert_eq!(count(&s, "SELECT COUNT(*) FROM my_list"), 2);
        let ml = s.my_list(ProfileId::DEFAULT).unwrap();
        assert_eq!(
            ml.iter().map(|c| c.item.clone()).collect::<Vec<_>>(),
            vec![
                ItemRef::trex(Kind::Show, "10"),
                ItemRef::jf(Kind::Movie, "jm1")
            ]
        );
        // The UI reads the seeded state.
        let d = s
            .details(ProfileId::DEFAULT, &ItemRef::jf(Kind::Show, "js1"))
            .unwrap()
            .unwrap();
        assert_eq!(d.play_label, "Resume S1 · E2");
        assert!(
            s.details(ProfileId::DEFAULT, &ItemRef::jf(Kind::Movie, "jm1"))
                .unwrap()
                .unwrap()
                .watched
        );
        let cw: Vec<ItemRef> = s
            .continue_watching(ProfileId::DEFAULT)
            .unwrap()
            .into_iter()
            .map(|c| c.item)
            .collect();
        assert_eq!(
            cw,
            vec![
                ItemRef::jf(Kind::Episode, "je2"),
                ItemRef::jf(Kind::Movie, "jm2")
            ],
            "jellyfin_continue is not read; Trex items are gone from the (empty) catalogue"
        );
        for idx in [
            "wh_profile_updated",
            "wh_profile_series",
            "ml_profile_added",
        ] {
            assert_eq!(
                count(
                    &s,
                    &format!(
                        "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='{idx}'"
                    )
                ),
                1,
                "{idx}"
            );
        }
        drop(s);
        // Reopening runs nothing again.
        let s = Store::open(&p).unwrap();
        assert_eq!(count(&s, "SELECT COUNT(*) FROM watch_history"), 7);
        assert_eq!(count(&s, "SELECT COUNT(*) FROM profiles"), 2);
    }

    #[test]
    fn v6_custom_profiles_are_preserved_by_v7() {
        use crate::model::{ProfileId, SubtitleLang};
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ember.db");
        let conn = Connection::open(&p).unwrap();
        for (i, sql) in schema::migrations().into_iter().take(6).enumerate() {
            conn.execute_batch(&sql).unwrap();
            conn.pragma_update(None, "user_version", (i + 1) as i64)
                .unwrap();
        }
        conn.execute(
            "INSERT INTO profiles(id, name, color, created, sort) VALUES(2, 'Guest', 3, 1, 1)",
            [],
        )
        .unwrap();
        drop(conn);

        let s = Store::open(&p).unwrap();
        assert_eq!(s.schema_version().unwrap(), 8);
        let profiles = s.profiles().unwrap();
        assert_eq!(profiles.len(), 2);
        assert_eq!(
            (profiles[0].id, profiles[0].name.as_str(), profiles[0].subtitle_lang),
            (ProfileId::DEFAULT, "Home", SubtitleLang::En)
        );
        assert_eq!(
            (profiles[1].id, profiles[1].name.as_str(), profiles[1].subtitle_lang),
            (ProfileId(2), "Guest", SubtitleLang::En)
        );
    }

    #[test]
    fn refuses_a_database_from_a_newer_build() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("ember.db");
        drop(Store::open(&p).unwrap());
        let too_new = schema::migrations().len() as i64 + 1;
        Connection::open(&p)
            .unwrap()
            .execute_batch(&format!("PRAGMA user_version = {too_new}"))
            .unwrap();
        let e = Store::open(&p).err().expect("refused");
        assert_eq!(
            SchemaTooNew::of(&e),
            Some(&SchemaTooNew {
                db: too_new,
                known: too_new - 1
            })
        );
        assert!(e.to_string().contains("newer than this build"), "{e}");
        // Nothing was touched.
        let v: i64 = Connection::open(&p)
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, too_new);
    }

    /// Migrates a copy of a real database: `EMBER_DB_COPY=/tmp/x/ember.db cargo test -p
    /// ember-data real_db_copy -- --ignored --nocapture`. Never point it at the live file.
    #[test]
    #[ignore]
    fn real_db_copy_migrates() {
        let Ok(path) = std::env::var("EMBER_DB_COPY") else {
            return;
        };
        let p = Path::new(&path);
        let tables = ["watch_history", "my_list", "profiles"];
        let raw = Connection::open(p).unwrap();
        let has = |c: &Connection, t: &str| -> bool {
            c.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?",
                [t],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
                > 0
        };
        let n = |c: &Connection, sql: &str| -> i64 { c.query_row(sql, [], |r| r.get(0)).unwrap() };
        let v: i64 = n(&raw, "PRAGMA user_version");
        println!("before: user_version {v}");
        for t in tables {
            if has(&raw, t) {
                println!(
                    "before: {t} {}",
                    n(&raw, &format!("SELECT COUNT(*) FROM {t}"))
                );
            } else {
                println!("before: {t} (no table)");
            }
        }
        let sources: Vec<String> = raw
            .prepare("SELECT DISTINCT source FROM my_list")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        println!("before: my_list sources {sources:?}");
        let jf_movies = n(
            &raw,
            "SELECT COUNT(*) FROM jellyfin_items WHERE kind='movie' AND (played != 0 OR position_secs >= 30)",
        );
        let jf_eps = n(
            &raw,
            "SELECT COUNT(*) FROM jellyfin_episodes WHERE played != 0 OR position_secs > 0",
        );
        let before_wh = if v < 5 {
            n(&raw, "SELECT COUNT(*) FROM watch_history")
        } else {
            -1
        };
        let before_ml = n(&raw, "SELECT COUNT(*) FROM my_list");
        println!("before: jellyfin movies to seed {jf_movies}, episodes to seed {jf_eps}");
        drop(raw);
        let s = Store::open(p).unwrap();
        println!("after: user_version {}", s.schema_version().unwrap());
        for t in tables {
            println!(
                "after: {t} {}",
                count(&s, &format!("SELECT COUNT(*) FROM {t}"))
            );
        }
        for (src, k) in [
            ("trex", "movie"),
            ("trex", "episode"),
            ("jf", "movie"),
            ("jf", "episode"),
        ] {
            println!(
                "after: watch_history {src}/{k} {}",
                count(
                    &s,
                    &format!(
                        "SELECT COUNT(*) FROM watch_history WHERE source='{src}' AND kind='{k}'"
                    )
                )
            );
        }
        if v < 5 {
            assert_eq!(
                count(&s, "SELECT COUNT(*) FROM watch_history"),
                before_wh + jf_movies + jf_eps
            );
            assert_eq!(
                count(&s, "SELECT COUNT(*) FROM my_list WHERE profile=1"),
                before_ml
            );
            assert_eq!(
                count(&s, "SELECT COUNT(*) FROM watch_history WHERE profile != 1"),
                0
            );
        }
        let p1 = crate::model::ProfileId::DEFAULT;
        println!(
            "after: continue {} / my list {} cards for profile 1",
            s.continue_watching(p1).unwrap().len(),
            s.my_list(p1).unwrap().len()
        );
    }
}
