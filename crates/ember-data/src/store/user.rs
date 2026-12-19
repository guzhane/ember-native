//! The UI's own small writes, per profile: watch history (both sources), Mark watched,
//! My List.
//!
//! Watch state is Ember's own for Jellyfin too: these never touch the `jellyfin_*` mirror.
//! Sending a Jellyfin change to the server ([`crate::sync::SyncHandle::mark_watched`]) is the
//! caller's choice (only for [`ProfileId::DEFAULT`]).

use super::read::DONE;
use super::{now, Result, Store};
use crate::model::{ItemRef, Kind, ProfileId, Source};
use rusqlite::{params, OptionalExtension};

/// Positions under this many seconds are not worth remembering (a misclick).
pub const MIN_POSITION: i64 = 30;

impl Store {
    /// Records playback progress for `profile` (call on stop and periodically). Ignored for
    /// positions under 30 s, unknown durations and shows. Returns whether a record was
    /// written. `finished` is recomputed from the position (>= 92 %), so a later call can
    /// undo [`Store::mark_finished`]: mark finished after the last progress write.
    ///
    /// Trex keeps only the latest episode of each show; Jellyfin keeps one row per episode.
    pub fn record_progress(
        &mut self,
        profile: ProfileId,
        item: &ItemRef,
        pos_secs: i64,
        total_secs: i64,
    ) -> Result<bool> {
        if total_secs <= 0 || pos_secs < MIN_POSITION {
            return Ok(false);
        }
        let finished = pos_secs as f64 / total_secs as f64 >= DONE;
        match item.kind {
            Kind::Movie => {
                self.conn.execute(
                    "INSERT OR REPLACE INTO watch_history(profile, source, kind, id, pos, total, finished, updated)
                     VALUES(?,?,'movie',?,?,?,?,?)",
                    params![profile.0, item.source.as_str(), item.id, pos_secs, total_secs, finished, now()],
                )?;
            }
            Kind::Episode => {
                let (sid, season, episode) = self.episode_pos(item)?;
                self.put_episode_history(
                    profile,
                    item.source,
                    &item.id,
                    &sid,
                    (season, episode),
                    (pos_secs, total_secs),
                    finished,
                )?;
            }
            Kind::Show => return Ok(false),
        }
        Ok(true)
    }

    /// Marks a movie or episode finished whatever its position (autoplay moving on near the
    /// end). Call it after the stop path's [`Store::record_progress`], which would otherwise
    /// recompute `finished` from the position. Shows are ignored.
    pub fn mark_finished(&mut self, profile: ProfileId, item: &ItemRef) -> Result<()> {
        if item.kind == Kind::Show {
            return Ok(());
        }
        self.mark_watched(profile, item, true)
    }

    /// `(series id, season, episode)` of an episode, from the catalogue; empty/zero when unknown.
    fn episode_pos(&self, item: &ItemRef) -> Result<(String, i32, i32)> {
        match item.source {
            Source::Trex => self.trex_episode_pos(&item.id),
            Source::Jellyfin => self.jf_episode_pos(&item.id),
        }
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

    fn jf_episode_pos(&self, id: &str) -> Result<(String, i32, i32)> {
        Ok(self
            .conn
            .query_row(
                "SELECT series_id, season, episode FROM jellyfin_episodes WHERE id=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .unwrap_or_default())
    }

    /// Writes an episode record; for Trex also drops the show's other episodes (latest only).
    #[allow(clippy::too_many_arguments)]
    fn put_episode_history(
        &mut self,
        profile: ProfileId,
        source: Source,
        id: &str,
        sid: &str,
        (season, episode): (i32, i32),
        (pos, total): (i64, i64),
        finished: bool,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO watch_history(profile, source, kind, id, series_id, season, episode, pos, total, finished, updated)
             VALUES(?,?,'episode',?,?,?,?,?,?,?,?)",
            params![profile.0, source.as_str(), id, sid, season, episode, pos, total, finished, now()],
        )?;
        if source == Source::Trex && !sid.is_empty() {
            tx.execute(
                "DELETE FROM watch_history WHERE profile=? AND source='trex' AND kind='episode' AND series_id=? AND id != ?",
                params![profile.0, sid, id],
            )?;
        }
        tx.commit()
    }

    /// Mark watched / unwatched from the Info page, for `profile`.
    ///
    /// Movies and episodes (both sources): watched marks the record finished and keeps its
    /// position, so a later "unwatched" returns an in-progress title to Continue Watching
    /// where it was; unwatched drops the record unless it holds a real position.
    ///
    /// Shows: Trex marks its last known episode finished (history keeps only the latest
    /// episode, earlier ones count as watched); Jellyfin marks every known episode (season
    /// > 0) finished. Unwatched forgets the show's history.
    ///
    /// Local only: send a Jellyfin change to the server with
    /// [`crate::sync::SyncHandle::mark_watched`] when that is wanted.
    pub fn mark_watched(
        &mut self,
        profile: ProfileId,
        item: &ItemRef,
        watched: bool,
    ) -> Result<()> {
        match (item.source, item.kind) {
            (src, Kind::Movie) => self.mark_hist(profile, src, "movie", &item.id, watched, None)?,
            (src, Kind::Episode) => {
                let pos = self.episode_pos(item)?;
                self.mark_hist(profile, src, "episode", &item.id, watched, Some(pos))?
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
                        self.put_episode_history(
                            profile,
                            Source::Trex,
                            &id,
                            &item.id,
                            (s, e),
                            (0, 0),
                            true,
                        )?;
                    }
                } else {
                    self.forget_show(profile, Source::Trex, &item.id)?;
                }
            }
            (Source::Jellyfin, Kind::Show) => {
                if watched {
                    self.conn.execute(
                        "INSERT INTO watch_history(profile, source, kind, id, series_id, season, episode, pos, total, finished, updated)
                         SELECT ?1, 'jf', 'episode', id, series_id, season, episode, 0, runtime_secs, 1, ?2
                         FROM jellyfin_episodes WHERE series_id=?3 AND season > 0
                         ON CONFLICT(profile, source, kind, id) DO UPDATE SET finished=1, updated=excluded.updated",
                        params![profile.0, now(), item.id],
                    )?;
                } else {
                    self.forget_show(profile, Source::Jellyfin, &item.id)?;
                }
            }
        }
        Ok(())
    }

    fn forget_show(&mut self, profile: ProfileId, source: Source, series_id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM watch_history WHERE profile=? AND source=? AND kind='episode' AND series_id=?",
            params![profile.0, source.as_str(), series_id],
        )?;
        Ok(())
    }

    fn mark_hist(
        &mut self,
        profile: ProfileId,
        source: Source,
        kind: &str,
        id: &str,
        watched: bool,
        ep: Option<(String, i32, i32)>,
    ) -> Result<()> {
        let existing = self.history(profile, source, kind, id)?;
        let key = params![profile.0, source.as_str(), kind, id];
        if watched {
            match existing {
                Some(_) => {
                    self.conn.execute(
                        "UPDATE watch_history SET finished=1, updated=?5 WHERE profile=?1 AND source=?2 AND kind=?3 AND id=?4",
                        params![profile.0, source.as_str(), kind, id, now()],
                    )?;
                    if let Some((sid, _, _)) =
                        ep.filter(|(sid, _, _)| source == Source::Trex && !sid.is_empty())
                    {
                        self.conn.execute(
                            "DELETE FROM watch_history WHERE profile=? AND source='trex' AND kind='episode' AND series_id=? AND id != ?",
                            params![profile.0, sid, id],
                        )?;
                    }
                }
                None => match ep {
                    Some((sid, s, e)) => {
                        self.put_episode_history(profile, source, id, &sid, (s, e), (0, 0), true)?
                    }
                    None => {
                        self.conn.execute(
                            "INSERT INTO watch_history(profile, source, kind, id, finished, updated) VALUES(?,?,?,?,1,?)",
                            params![profile.0, source.as_str(), kind, id, now()],
                        )?;
                    }
                },
            }
        } else if let Some(h) = existing {
            if h.total > 0 && h.pos >= MIN_POSITION && (h.pos as f64) < h.total as f64 * DONE {
                self.conn.execute(
                    "UPDATE watch_history SET finished=0, updated=?5 WHERE profile=?1 AND source=?2 AND kind=?3 AND id=?4",
                    params![profile.0, source.as_str(), kind, id, now()],
                )?;
            } else {
                self.conn.execute(
                    "DELETE FROM watch_history WHERE profile=?1 AND source=?2 AND kind=?3 AND id=?4",
                    key,
                )?;
            }
        }
        Ok(())
    }

    /// Adds `item` to `profile`'s My List as added at unix time `added` (imports); false when it is
    /// already there (left unchanged).
    pub fn add_to_my_list(
        &mut self,
        profile: ProfileId,
        item: &ItemRef,
        added: i64,
    ) -> Result<bool> {
        if self.in_my_list(profile, item)? {
            return Ok(false);
        }
        let (title, poster, year) = match self.card(profile, item)? {
            Some(c) => (c.title, c.image, c.year),
            None => (String::new(), String::new(), None),
        };
        self.conn.execute(
            "INSERT INTO my_list(profile, source, kind, id, title, poster, year, added) VALUES(?,?,?,?,?,?,?,?)",
            params![profile.0, item.source.as_str(), item.kind.as_str(), item.id, title, poster, year, added],
        )?;
        Ok(true)
    }

    /// Adds or removes `item`; returns true if it is now in My List.
    pub fn toggle_my_list(&mut self, profile: ProfileId, item: &ItemRef) -> Result<bool> {
        if self.in_my_list(profile, item)? {
            self.conn.execute(
                "DELETE FROM my_list WHERE profile=? AND source=? AND kind=? AND id=?",
                params![profile.0, item.source.as_str(), item.kind.as_str(), item.id],
            )?;
            return Ok(false);
        }
        let (title, poster, year) = match self.card(profile, item)? {
            Some(c) => (c.title, c.image, c.year),
            None => (String::new(), String::new(), None),
        };
        self.conn.execute(
            "INSERT OR REPLACE INTO my_list(profile, source, kind, id, title, poster, year, added) VALUES(?,?,?,?,?,?,?,?)",
            params![profile.0, item.source.as_str(), item.kind.as_str(), item.id, title, poster, year, now()],
        )?;
        Ok(true)
    }
}
