//! Live TV guide storage (`epg` table, see [`crate::epg`]).

use super::{Result, Store};
use crate::epg::{now_next_for, EpgRow, KEEP_AHEAD, KEEP_PAST, MAX_PROGRAMME_SECS};
use crate::model::{NowNext, Programme};
use rusqlite::params;
use std::collections::HashMap;

/// The stored guide in memory, for now/next over a whole grid in microseconds (an indexed
/// SQLite lookup per channel costs ~25 µs on the laptop, too slow × 381 on the Pi).
/// Built on first use and again when `meta.live_gen` or `meta.epg_gen` moves.
pub(crate) struct Guide {
    stamp: (i64, i64),
    slot: HashMap<i64, usize>,
    rows: Vec<Vec<EpgRow>>,
}

impl Store {
    /// Guide id of each stored Live TV channel: its own `epg_channel_id`, else the id of the
    /// curated channels with the same channel key (`TRT 1 4K` → `TRT 1 HD`'s), when those
    /// agree on exactly one id. Channels without either are left out.
    pub fn epg_keys(&self) -> Result<HashMap<i64, String>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT stream_id, epg_id, ckey FROM live_channels ORDER BY sort")?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // ckey → the one guide id its channels use (None once two differ).
        let mut by_key: HashMap<&str, Option<&str>> = HashMap::new();
        for (_, epg, ckey) in &rows {
            let epg = epg.trim();
            if epg.is_empty() || ckey.is_empty() {
                continue;
            }
            by_key
                .entry(ckey.as_str())
                .and_modify(|e| {
                    if *e != Some(epg) {
                        *e = None
                    }
                })
                .or_insert(Some(epg));
        }
        let mut out = HashMap::with_capacity(rows.len());
        for (sid, epg, ckey) in &rows {
            let epg = epg.trim();
            let key = if !epg.is_empty() {
                Some(epg)
            } else {
                by_key.get(ckey.as_str()).copied().flatten()
            };
            if let Some(k) = key {
                out.insert(*sid, k.to_string());
            }
        }
        Ok(out)
    }

    /// Distinct guide ids of the stored channels, each with a stream that carries it (the
    /// provider resolves `get_short_epg` through the stream's own id), in channel order.
    pub fn epg_sources(&self) -> Result<Vec<(String, i64)>> {
        let mut st = self.conn.prepare_cached(
            "SELECT TRIM(epg_id), MIN(stream_id), MIN(sort) AS s FROM live_channels
             WHERE TRIM(epg_id) != '' GROUP BY TRIM(epg_id) ORDER BY s",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect()
    }

    /// Stores one guide pass: `fetched` replaces those ids' rows; ids not in `keep` (channels
    /// that left the list) are dropped; everything outside `[now - KEEP_PAST, now +
    /// KEEP_AHEAD)` or longer than [`MAX_PROGRAMME_SECS`] is pruned. One transaction; stamps
    /// `meta.epg_sync` when something was fetched.
    pub fn replace_epg(
        &mut self,
        fetched: &[(String, Vec<EpgRow>)],
        keep: &[String],
        now: i64,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut del = tx.prepare("DELETE FROM epg WHERE ch=?")?;
            let mut ins =
                tx.prepare("INSERT INTO epg(ch, start, stop, title, descr) VALUES(?,?,?,?,?)")?;
            for (ch, rows) in fetched {
                del.execute([ch])?;
                for r in rows {
                    ins.execute(params![ch, r.start, r.stop, r.title, r.description])?;
                }
            }
            tx.execute(
                // Junk lengths too: rows stored by builds before the 12 h filter.
                "DELETE FROM epg WHERE stop <= ?1 OR start >= ?2 OR stop - start > ?3",
                params![now - KEEP_PAST, now + KEEP_AHEAD, MAX_PROGRAMME_SECS],
            )?;
            tx.execute_batch("CREATE TEMP TABLE IF NOT EXISTS epg_keep(ch TEXT PRIMARY KEY); DELETE FROM epg_keep;")?;
            let mut k = tx.prepare("INSERT OR IGNORE INTO epg_keep(ch) VALUES(?)")?;
            for ch in keep {
                k.execute([ch])?;
            }
            tx.execute(
                "DELETE FROM epg WHERE ch NOT IN (SELECT ch FROM epg_keep)",
                [],
            )?;
            // A pass that got nothing is not a fresh guide.
            if !fetched.is_empty() {
                tx.execute(
                    "INSERT OR REPLACE INTO meta(key, value) VALUES('epg_sync', ?)",
                    [now.to_string()],
                )?;
            }
            tx.execute(
                "INSERT INTO meta(key, value) VALUES('epg_gen', '1')
                 ON CONFLICT(key) DO UPDATE SET value = CAST(value AS INTEGER) + 1",
                [],
            )?;
        }
        tx.commit()
    }

    /// Unix time of the last stored guide pass.
    pub fn epg_synced(&self) -> Result<Option<i64>> {
        Ok(self.meta("epg_sync")?.and_then(|v| v.parse().ok()))
    }

    fn epg_rows(&self, ch: &str, from: i64, to: i64, limit: i64) -> Result<Vec<EpgRow>> {
        let mut st = self.conn.prepare_cached(
            "SELECT start, stop, title, descr FROM epg WHERE ch=?1 AND start < ?3 AND stop > ?2
             ORDER BY start LIMIT ?4",
        )?;
        let rows = st.query_map(params![ch, from, to, limit], |r| {
            Ok(EpgRow {
                start: r.get(0)?,
                stop: r.get(1)?,
                title: r.get(2)?,
                description: r.get(3)?,
            })
        })?;
        rows.collect()
    }

    fn guide_stamp(&self) -> Result<(i64, i64)> {
        let mut st = self.conn.prepare_cached(
            "SELECT COALESCE(MAX(CASE key WHEN 'live_gen' THEN CAST(value AS INTEGER) END), 0),
                    COALESCE(MAX(CASE key WHEN 'epg_gen' THEN CAST(value AS INTEGER) END), 0)
             FROM meta WHERE key IN ('live_gen', 'epg_gen')",
        )?;
        st.query_row([], |r| Ok((r.get(0)?, r.get(1)?)))
    }

    /// Builds the in-memory guide now when it is missing or stale (otherwise the next
    /// [`Store::epg_now_next`] pays for it: ~1–2 ms for the real guide on the Pi). Call it on
    /// [`crate::sync::Change::Live`].
    pub fn prepare_epg(&self) -> Result<()> {
        let stamp = self.guide_stamp()?;
        if self
            .guide
            .borrow()
            .as_ref()
            .is_some_and(|g| g.stamp == stamp)
        {
            return Ok(());
        }
        let keys = self.epg_keys()?;
        let mut by_ch: HashMap<String, usize> = HashMap::new();
        let mut rows: Vec<Vec<EpgRow>> = Vec::new();
        let mut st = self
            .conn
            .prepare_cached("SELECT ch, start, stop, title, descr FROM epg ORDER BY ch, start")?;
        let mut q = st.query([])?;
        while let Some(r) = q.next()? {
            let ch: String = r.get(0)?;
            let i = *by_ch.entry(ch).or_insert_with(|| {
                rows.push(Vec::new());
                rows.len() - 1
            });
            rows[i].push(EpgRow {
                start: r.get(1)?,
                stop: r.get(2)?,
                title: r.get(3)?,
                description: r.get(4)?,
            });
        }
        let slot = keys
            .into_iter()
            .filter_map(|(sid, k)| by_ch.get(&k).map(|&i| (sid, i)))
            .collect();
        *self.guide.borrow_mut() = Some(Guide { stamp, slot, rows });
        Ok(())
    }

    /// Now and next for `stream_ids` at unix time `at` (usually [`super::now`]), in the same
    /// order; channels without a guide get `None`s. One call for a whole grid, from the
    /// in-memory guide ([`Store::prepare_epg`]).
    ///
    /// Answers change at [`crate::epg::valid_until`]; re-query then (no sync event fires when
    /// a programme ends).
    pub fn epg_now_next(&self, stream_ids: &[i64], at: i64) -> Result<Vec<NowNext>> {
        self.prepare_epg()?;
        let guide = self.guide.borrow();
        let Some(g) = guide.as_ref() else {
            return Ok(Vec::new());
        };
        Ok(stream_ids
            .iter()
            .map(|&sid| {
                let rows = g.slot.get(&sid).map_or(&[][..], |&i| &g.rows[i][..]);
                now_next_for(sid, rows, at)
            })
            .collect())
    }

    /// One channel's programmes overlapping `[from, to)`, in start order (a channel's
    /// schedule page). Overlapping provider entries are returned as they are.
    pub fn epg_schedule(&self, stream_id: i64, from: i64, to: i64) -> Result<Vec<Programme>> {
        let Some(k) = self.epg_keys()?.remove(&stream_id) else {
            return Ok(Vec::new());
        };
        Ok(self
            .epg_rows(&k, from, to, 1000)?
            .into_iter()
            .map(|r| Programme {
                title: r.title,
                start: r.start,
                stop: r.stop,
                description: r.description,
            })
            .collect())
    }
}
