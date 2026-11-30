//! The single local SQLite database, `ember.db` (SPEC §6).
//!
//! One [`Store`] per thread: the UI keeps one for reads and its own small mutations (watch
//! history, My List), the sync thread opens another for bulk writes. WAL mode lets the UI read
//! the last committed snapshot while sync writes, and sync applies each batch in one short
//! transaction after its network fetches, so UI reads never wait behind a download.

mod epg;
mod maint;
mod read;
pub(crate) mod schema;
mod search;
mod user;
pub mod write;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use maint::{Purged, PURGE_AFTER};
pub use rusqlite::Error as StoreError;
pub type Result<T> = std::result::Result<T, StoreError>;

/// Details and ratings older than this are refetched (provider info, MDBList).
pub const DETAILS_TTL: i64 = 7 * 86400;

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
}
