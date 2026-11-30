//! The UI's own small writes: Trex watch history, Mark watched, My List.
//!
//! Jellyfin keeps its own progress; marking a Jellyfin item here only updates the local copy so
//! the UI redraws at once. The server call goes through [`crate::sync::SyncHandle`].

use super::read::DONE;
use super::{now, Result, Store};
use crate::model::{ItemRef, Kind, Source};
use rusqlite::{params, OptionalExtension};

/// Trex positions under this many seconds are not worth remembering (a misclick).
pub const MIN_POSITION: i64 = 30;

impl Store {
    /// Records Trex playback progress (call on stop and periodically). Ignored for Jellyfin
    /// items, for positions under 30 s and for unknown durations. Returns whether a record was
    /// written. Only the latest episode of each show is kept.
    pub fn record_progress(
        &mut self,
        item: &ItemRef,
        pos_secs: i64,
        total_secs: i64,
    ) -> Result<bool> {
        if item.source != Source::Trex || total_secs <= 0 || pos_secs < MIN_POSITION {
            return Ok(false);
        }
        let finished = pos_secs as f64 / total_secs as f64 >= DONE;
        match item.kind {
            Kind::Movie => {
                self.conn.execute(
                    "INSERT OR REPLACE INTO watch_history(kind, id, pos, total, finished, updated) VALUES('movie',?,?,?,?,?)",
                    params![item.id, pos_secs, total_secs, finished, now()],
                )?;
            }
            Kind::Episode => {
                let (sid, season, episode) = self.trex_episode_pos(&item.id)?;
                self.put_episode_history(
                    &item.id, &sid, season, episode, pos_secs, total_secs, finished,
                )?;
            }
            Kind::Show => return Ok(false),
        }
        Ok(true)
    }

    fn trex_episode_pos(&self, id: &str) -> Result<(String, i32, i32)> {
        Ok(self
            .conn
            .query_row(
                "SELECT series_id, season, episode FROM trex_episodes WHERE id=?",
                [id],
                |r| Ok((r.get::<_, i64>(0)?.to_string(), r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .unwrap_or_default())
    }

    #[allow(clippy::too_many_arguments)]
    fn put_episode_history(
        &mut self,
        id: &str,
        sid: &str,
        season: i32,
        episode: i32,
        pos: i64,
        total: i64,
        finished: bool,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO watch_history(kind, id, series_id, season, episode, pos, total, finished, updated)
             VALUES('episode',?,?,?,?,?,?,?,?)",
            params![id, sid, season, episode, pos, total, finished, now()],
        )?;
        if !sid.is_empty() {
            tx.execute(
                "DELETE FROM watch_history WHERE kind='episode' AND series_id=? AND id != ?",
                [sid, id],
            )?;
        }
        tx.commit()
    }

    /// Mark watched / unwatched from the Info page.
    ///
    /// Trex (Ember's rules): watched marks the record finished and keeps its position, so a
    /// later "unwatched" returns an in-progress title to Continue Watching where it was;
    /// unwatched drops the record unless it holds a real position. A show marks its next
    /// episode (watched) or forgets the show's history (unwatched).
    ///
    /// Jellyfin: updates the local copy only; send the change with
    /// [`crate::sync::SyncHandle::mark_watched`].
    pub fn mark_watched(&mut self, item: &ItemRef, watched: bool) -> Result<()> {
        match (item.source, item.kind) {
            (Source::Jellyfin, Kind::Movie | Kind::Show) => {
                self.conn.execute(
                    "UPDATE jellyfin_items SET played=?, position_secs=CASE WHEN ? THEN 0 ELSE position_secs END,
                     unplayed=CASE WHEN ? THEN 0 ELSE unplayed END WHERE id=?",
                    params![watched, watched, watched, item.id],
                )?;
                if item.kind == Kind::Show {
                    self.conn.execute(
                        "UPDATE jellyfin_episodes SET played=?, position_secs=0 WHERE series_id=?",
                        params![watched, item.id],
                    )?;
                }
                if watched {
                    self.conn
                        .execute("DELETE FROM jellyfin_continue WHERE item_id=?", [&item.id])?;
                }
            }
            (Source::Jellyfin, Kind::Episode) => {
                self.conn.execute(
                    "UPDATE jellyfin_episodes SET played=?, position_secs=CASE WHEN ? THEN 0 ELSE position_secs END WHERE id=?",
                    params![watched, watched, item.id],
                )?;
                if watched {
                    self.conn
                        .execute("DELETE FROM jellyfin_continue WHERE item_id=?", [&item.id])?;
                }
            }
            (Source::Trex, Kind::Movie) => self.mark_trex("movie", &item.id, watched, None)?,
            (Source::Trex, Kind::Episode) => {
                let pos = self.trex_episode_pos(&item.id)?;
                self.mark_trex("episode", &item.id, watched, Some(pos))?
            }
            (Source::Trex, Kind::Show) => {
                if watched {
                    // The last known episode, finished: nothing left to continue.
                    let last: Option<(String, i32, i32)> = self
                        .conn
                        .query_row(
                            "SELECT id, season, episode FROM trex_episodes WHERE series_id=? AND season > 0
                             ORDER BY season DESC, episode DESC LIMIT 1",
                            [item.id.parse::<i64>().unwrap_or(-1)],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                        )
                        .optional()?;
                    if let Some((id, s, e)) = last {
                        self.put_episode_history(&id, &item.id, s, e, 0, 0, true)?;
                    }
                } else {
                    self.conn.execute(
                        "DELETE FROM watch_history WHERE kind='episode' AND series_id=?",
                        [&item.id],
                    )?;
                }
            }
        }
        Ok(())
    }

    fn mark_trex(
        &mut self,
        kind: &str,
        id: &str,
        watched: bool,
        ep: Option<(String, i32, i32)>,
    ) -> Result<()> {
        let existing = self.history(kind, id)?;
        if watched {
            match existing {
                Some(_) => {
                    self.conn.execute(
                        "UPDATE watch_history SET finished=1, updated=? WHERE kind=? AND id=?",
                        params![now(), kind, id],
                    )?;
                    if let Some((sid, _, _)) = ep.filter(|(sid, _, _)| !sid.is_empty()) {
                        self.conn.execute(
                            "DELETE FROM watch_history WHERE kind='episode' AND series_id=? AND id != ?",
                            [sid.as_str(), id],
                        )?;
                    }
                }
                None => match ep {
                    Some((sid, s, e)) => self.put_episode_history(id, &sid, s, e, 0, 0, true)?,
                    None => {
                        self.conn.execute(
                            "INSERT INTO watch_history(kind, id, finished, updated) VALUES(?,?,1,?)",
                            params![kind, id, now()],
                        )?;
                    }
                },
            }
        } else if let Some(h) = existing {
            if h.total > 0 && h.pos >= MIN_POSITION && (h.pos as f64) < h.total as f64 * DONE {
                self.conn.execute(
                    "UPDATE watch_history SET finished=0, updated=? WHERE kind=? AND id=?",
                    params![now(), kind, id],
                )?;
            } else {
                self.conn.execute(
                    "DELETE FROM watch_history WHERE kind=? AND id=?",
                    [kind, id],
                )?;
            }
        }
        Ok(())
    }

    /// Adds `item` to My List as added at unix time `added` (imports); false when it is
    /// already there (left unchanged).
    pub fn add_to_my_list(&mut self, item: &ItemRef, added: i64) -> Result<bool> {
        if self.in_my_list(item)? {
            return Ok(false);
        }
        let (title, poster, year) = match self.card(item)? {
            Some(c) => (c.title, c.image, c.year),
            None => (String::new(), String::new(), None),
        };
        self.conn.execute(
            "INSERT INTO my_list(source, kind, id, title, poster, year, added) VALUES(?,?,?,?,?,?,?)",
            params![item.source.as_str(), item.kind.as_str(), item.id, title, poster, year, added],
        )?;
        Ok(true)
    }

    /// Adds or removes `item`; returns true if it is now in My List.
    pub fn toggle_my_list(&mut self, item: &ItemRef) -> Result<bool> {
        if self.in_my_list(item)? {
            self.conn.execute(
                "DELETE FROM my_list WHERE source=? AND kind=? AND id=?",
                [item.source.as_str(), item.kind.as_str(), &item.id],
            )?;
            return Ok(false);
        }
        let (title, poster, year) = match self.card(item)? {
            Some(c) => (c.title, c.image, c.year),
            None => (String::new(), String::new(), None),
        };
        self.conn.execute(
            "INSERT OR REPLACE INTO my_list(source, kind, id, title, poster, year, added) VALUES(?,?,?,?,?,?,?)",
            params![item.source.as_str(), item.kind.as_str(), item.id, title, poster, year, now()],
        )?;
        Ok(true)
    }
}
