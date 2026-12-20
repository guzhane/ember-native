//! Schema migrations, applied in order and tracked with `PRAGMA user_version`.
//! Never edit a shipped migration: append a new one.

use regex_lite::Regex;
use std::sync::OnceLock;

/// Migration `n` (1-based) brings the database from `user_version = n-1` to `n`.
pub fn migrations() -> Vec<String> {
    vec![
        format!(
            "{V1}\n{}\n{}\nINSERT INTO meta(key, value) VALUES('trex_gen', 'a');",
            gen_names(CATALOGUE, "a"),
            gen_names(CATALOGUE, "b")
        ),
        // v2: FTS5 tables replaced by the in-memory search index (early v1 databases have them).
        GENERATIONS
            .iter()
            .flat_map(|g| {
                ["movies", "series"].map(|k| {
                    format!(
                "DROP TABLE IF EXISTS trex_{k}_{g}_fts; DROP TABLE IF EXISTS trex_{k}_{g}_words;"
            )
                })
            })
            .collect::<Vec<_>>()
            .join("\n"),
        // v3: Live TV guide (see crate::epg), keyed by the provider's guide id.
        EPG.to_string(),
        // v4: "Because you watched" was dropped (removed from the Kodi setup on purpose).
        "DELETE FROM home_rows WHERE row = 'because'; DELETE FROM meta WHERE key = 'because_title';"
            .to_string(),
        // v5: Spotlight history (from the unmerged home-page-more-dynamic branch, which a Pi
        // already ran; `IF NOT EXISTS` keeps it harmless on databases that have it).
        SPOTLIGHT_HISTORY.to_string(),
        // v6: profiles; watch history (now both sources) and My List per profile.
        PROFILES.to_string(),
        // v7: per-profile default subtitle language + seed Han (en) and Nur (tr) when empty.
        PROFILE_SUBTITLES.to_string(),
        // v8: daily fresh recommendations (impressions, theme history, per-profile home rows).
        DAILY_FRESH.to_string(),
    ]
}

const DAILY_FRESH: &str = r#"
CREATE TABLE home_impressions(
  day INTEGER NOT NULL,
  profile INTEGER NOT NULL DEFAULT 0,
  bucket TEXT NOT NULL,
  tkey TEXT NOT NULL,
  PRIMARY KEY(day, profile, bucket, tkey));
CREATE INDEX home_imp_lookup ON home_impressions(profile, bucket, day);
CREATE TABLE theme_history(
  day INTEGER NOT NULL PRIMARY KEY,
  theme_id TEXT NOT NULL);
CREATE TABLE profile_home_rows(
  profile INTEGER NOT NULL,
  row TEXT NOT NULL,
  pos INTEGER NOT NULL,
  source TEXT NOT NULL,
  kind TEXT NOT NULL,
  id TEXT NOT NULL,
  PRIMARY KEY(profile, row, pos));
"#;

const PROFILE_SUBTITLES: &str = r#"
ALTER TABLE profiles ADD COLUMN subtitle_lang TEXT NOT NULL DEFAULT 'en';
UPDATE profiles
  SET name = 'Han', color = 0, subtitle_lang = 'en'
  WHERE id = 1 AND name = 'Home' AND pin = '' AND (SELECT COUNT(*) FROM profiles) = 1;
INSERT INTO profiles(id, name, color, pin, autoplay, subtitle_lang, created, sort)
  SELECT 2, 'Nur', 1, '', 1, 'tr', strftime('%s','now'), 1
  WHERE EXISTS (SELECT 1 FROM profiles WHERE id = 1 AND name = 'Han' AND pin = '')
    AND (SELECT COUNT(*) FROM profiles) = 1;
"#;

const SPOTLIGHT_HISTORY: &str = r#"
CREATE TABLE IF NOT EXISTS spotlight_history(
  day INTEGER NOT NULL,
  source TEXT NOT NULL,
  kind TEXT NOT NULL,
  id TEXT NOT NULL,
  PRIMARY KEY(day, source, kind, id));
CREATE INDEX IF NOT EXISTS spot_hist_day ON spotlight_history(day);
"#;

const PROFILES: &str = r#"
CREATE TABLE profiles(
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  color INTEGER NOT NULL DEFAULT 0,        -- index into the 8-colour avatar palette
  pin TEXT NOT NULL DEFAULT '',            -- '' = no PIN, else "<salt hex>$<sha256 hex>"
  autoplay INTEGER NOT NULL DEFAULT 1,
  created INTEGER NOT NULL DEFAULT 0,
  sort INTEGER NOT NULL DEFAULT 0);
INSERT INTO profiles(id, name, color, created, sort) VALUES(1, 'Home', 0, strftime('%s','now'), 0);

-- Movies: one row each. Trex episodes: only the latest per show. Jellyfin episodes: one row
-- per episode.
CREATE TABLE watch_history_v6(
  profile INTEGER NOT NULL, source TEXT NOT NULL,          -- 'jf' | 'trex' (Source::as_str)
  kind TEXT NOT NULL, id TEXT NOT NULL, series_id TEXT NOT NULL DEFAULT '',
  season INTEGER NOT NULL DEFAULT 0, episode INTEGER NOT NULL DEFAULT 0,
  pos INTEGER NOT NULL DEFAULT 0, total INTEGER NOT NULL DEFAULT 0,
  finished INTEGER NOT NULL DEFAULT 0, updated INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(profile, source, kind, id));
INSERT INTO watch_history_v6(profile, source, kind, id, series_id, season, episode, pos, total, finished, updated)
  SELECT 1, 'trex', kind, id, series_id, season, episode, pos, total, finished, updated FROM watch_history;
-- Seed profile 1 from the Jellyfin mirror so nothing is lost on upgrade.
INSERT OR IGNORE INTO watch_history_v6(profile, source, kind, id, pos, total, finished, updated)
  SELECT 1, 'jf', 'movie', id, position_secs, runtime_secs, played, last_played FROM jellyfin_items
  WHERE kind = 'movie' AND (played != 0 OR position_secs >= 30);
INSERT OR IGNORE INTO watch_history_v6(profile, source, kind, id, series_id, season, episode, pos, total, finished, updated)
  SELECT 1, 'jf', 'episode', id, series_id, season, episode, position_secs, runtime_secs, played, last_played
  FROM jellyfin_episodes WHERE played != 0 OR position_secs > 0;
DROP TABLE watch_history;
ALTER TABLE watch_history_v6 RENAME TO watch_history;
CREATE INDEX wh_profile_updated ON watch_history(profile, updated);
CREATE INDEX wh_profile_series ON watch_history(profile, source, series_id);

CREATE TABLE my_list_v6(profile INTEGER NOT NULL, source TEXT NOT NULL, kind TEXT NOT NULL, id TEXT NOT NULL,
  title TEXT NOT NULL DEFAULT '', poster TEXT NOT NULL DEFAULT '', year INTEGER, added INTEGER NOT NULL,
  PRIMARY KEY(profile, source, kind, id));
INSERT INTO my_list_v6(profile, source, kind, id, title, poster, year, added)
  SELECT 1, source, kind, id, title, poster, year, added FROM my_list;
DROP TABLE my_list;
ALTER TABLE my_list_v6 RENAME TO my_list;
CREATE INDEX ml_profile_added ON my_list(profile, added);
"#;

const EPG: &str = r#"
CREATE TABLE epg(
  ch TEXT NOT NULL,                       -- provider epg_channel_id (e.g. TRT1.tr)
  start INTEGER NOT NULL,                 -- unix seconds, UTC
  stop INTEGER NOT NULL,
  title TEXT NOT NULL,
  descr TEXT NOT NULL DEFAULT '');
CREATE INDEX epg_ch_start ON epg(ch, start);
"#;

/// The two catalogue generations. Sync fills the inactive one in short chunked transactions
/// and then flips `meta.trex_gen`, so the UI keeps reading a complete catalogue and its own
/// writes never wait behind a multi-second bulk load (≈6 s on the Pi's SD card).
pub const GENERATIONS: [&str; 2] = ["a", "b"];

/// Rewrites catalogue table/index names (`trex_movies`, `trex_movies_cover`, `trex_m_…`) to
/// generation `g` (`trex_movies_a`, `trex_movies_a_cover`, `trex_m_a_…`). Queries are written
/// with the plain names and pass through this.
pub fn gen_names(sql: &str, g: &str) -> String {
    static TABLES: OnceLock<Regex> = OnceLock::new();
    static INDEXES: OnceLock<Regex> = OnceLock::new();
    let t = TABLES.get_or_init(|| {
        Regex::new(
            r"\btrex_(movies|series|movie_cat|series_cat|categories)(_fts|_words|_cover|_canon)?\b",
        )
        .unwrap()
    });
    let i = INDEXES.get_or_init(|| Regex::new(r"\btrex_(m|s|mc|sc)_").unwrap());
    let s = t.replace_all(sql, format!("trex_${{1}}_{g}${{2}}").as_str());
    i.replace_all(&s, format!("trex_${{1}}_{g}_").as_str())
        .into_owned()
}

const V1: &str = r#"
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);

-- Jellyfin library (movies and series), synced from /Users/{id}/Items.
CREATE TABLE jellyfin_items(
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,                     -- movie | show
  title TEXT NOT NULL,
  sort_name TEXT NOT NULL,
  year INTEGER,
  mkey TEXT NOT NULL,                     -- text::match_key(title)
  imdb TEXT, tmdb TEXT, tvdb TEXT,
  overview TEXT NOT NULL DEFAULT '',
  genres TEXT NOT NULL DEFAULT '',        -- "Drama, Crime"
  runtime_secs INTEGER NOT NULL DEFAULT 0,
  played INTEGER NOT NULL DEFAULT 0,
  position_secs INTEGER NOT NULL DEFAULT 0,
  last_played INTEGER NOT NULL DEFAULT 0, -- unix seconds
  date_added INTEGER NOT NULL DEFAULT 0,
  unplayed INTEGER NOT NULL DEFAULT 0,    -- shows: unplayed episode count
  season_count INTEGER NOT NULL DEFAULT 0,
  rating REAL,
  poster TEXT NOT NULL DEFAULT '',
  backdrop TEXT NOT NULL DEFAULT '',
  logo TEXT NOT NULL DEFAULT '',
  fileinfo TEXT NOT NULL DEFAULT '',
  people TEXT NOT NULL DEFAULT '[]'       -- JSON [{name, role, image}]
);
CREATE INDEX jf_items_sort ON jellyfin_items(kind, sort_name);
CREATE INDEX jf_items_added ON jellyfin_items(kind, date_added);
CREATE INDEX jf_items_imdb ON jellyfin_items(imdb);
CREATE INDEX jf_items_tmdb ON jellyfin_items(tmdb);
CREATE INDEX jf_items_mkey ON jellyfin_items(kind, mkey, year);

CREATE TABLE jellyfin_episodes(
  id TEXT PRIMARY KEY,
  series_id TEXT NOT NULL,
  series_name TEXT NOT NULL DEFAULT '',
  season INTEGER NOT NULL DEFAULT 0,
  episode INTEGER NOT NULL DEFAULT 0,
  title TEXT NOT NULL DEFAULT '',
  overview TEXT NOT NULL DEFAULT '',
  runtime_secs INTEGER NOT NULL DEFAULT 0,
  played INTEGER NOT NULL DEFAULT 0,
  position_secs INTEGER NOT NULL DEFAULT 0,
  last_played INTEGER NOT NULL DEFAULT 0,
  thumb TEXT NOT NULL DEFAULT '',
  fileinfo TEXT NOT NULL DEFAULT ''
);
CREATE INDEX jf_eps_series ON jellyfin_episodes(series_id, season, episode);

-- Jellyfin's own Continue Watching (Resume + NextUp), newest first by last_played.
CREATE TABLE jellyfin_continue(
  item_id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,                     -- movie | episode
  last_played INTEGER NOT NULL DEFAULT 0
);

-- get_vod_info / get_series_info "info" objects, 7-day TTL.
CREATE TABLE trex_details_cache(kind TEXT NOT NULL, id TEXT NOT NULL, fetched INTEGER NOT NULL, data TEXT NOT NULL,
  PRIMARY KEY(kind, id));
-- Episodes from get_series_info, refreshed with the details cache.
CREATE TABLE trex_episodes(
  id TEXT PRIMARY KEY, series_id INTEGER NOT NULL, season INTEGER NOT NULL, episode INTEGER NOT NULL,
  title TEXT NOT NULL DEFAULT '', plot TEXT NOT NULL DEFAULT '', thumb TEXT NOT NULL DEFAULT '',
  duration_secs INTEGER NOT NULL DEFAULT 0, ext TEXT NOT NULL DEFAULT 'mp4', fileinfo TEXT NOT NULL DEFAULT '');
CREATE INDEX trex_eps_series ON trex_episodes(series_id, season, episode);

-- Live TV.
CREATE TABLE live_groups(id TEXT PRIMARY KEY, name TEXT NOT NULL, sort INTEGER NOT NULL DEFAULT 0);
CREATE TABLE live_channels(
  stream_id INTEGER PRIMARY KEY, name TEXT NOT NULL, num INTEGER NOT NULL DEFAULT 0, icon TEXT NOT NULL DEFAULT '',
  group_id TEXT NOT NULL DEFAULT '', epg_id TEXT NOT NULL DEFAULT '', ckey TEXT NOT NULL DEFAULT '',
  sort INTEGER NOT NULL DEFAULT 0);
CREATE INDEX live_ch_group ON live_channels(group_id, sort);
CREATE INDEX live_ch_ckey ON live_channels(ckey);
CREATE TABLE live_favourites(stream_id INTEGER PRIMARY KEY, pos INTEGER NOT NULL);

-- MDBList (7-day TTL; status 404 is a negative cache entry) and its daily request budget.
CREATE TABLE mdblist_cache(k TEXT PRIMARY KEY, fetched INTEGER NOT NULL, status INTEGER NOT NULL, data TEXT);
CREATE TABLE mdblist_usage(day TEXT PRIMARY KEY, n INTEGER NOT NULL);

-- Trakt responses (weekly trending, history, watched set, related).
CREATE TABLE trakt_cache(k TEXT PRIMARY KEY, fetched INTEGER NOT NULL, data TEXT NOT NULL);

-- Rows computed by sync: spotlight, trex_{movie,show}_{new,trend} (v1 also had because).
CREATE TABLE home_rows(row TEXT NOT NULL, pos INTEGER NOT NULL, source TEXT NOT NULL, kind TEXT NOT NULL,
  id TEXT NOT NULL, PRIMARY KEY(row, pos));

-- Trex playback progress (Jellyfin keeps its own). Episodes: only the latest per show.
CREATE TABLE watch_history(
  kind TEXT NOT NULL, id TEXT NOT NULL, series_id TEXT NOT NULL DEFAULT '',
  season INTEGER NOT NULL DEFAULT 0, episode INTEGER NOT NULL DEFAULT 0,
  pos INTEGER NOT NULL DEFAULT 0, total INTEGER NOT NULL DEFAULT 0,
  finished INTEGER NOT NULL DEFAULT 0, updated INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(kind, id));
CREATE INDEX wh_updated ON watch_history(updated);

CREATE TABLE my_list(source TEXT NOT NULL, kind TEXT NOT NULL, id TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
  poster TEXT NOT NULL DEFAULT '', year INTEGER, added INTEGER NOT NULL,
  PRIMARY KEY(source, kind, id));
"#;

/// Catalogue tables, created once per generation (see [`gen_names`]).
const CATALOGUE: &str = r#"
-- Trex (Xtream Codes) catalogue. dkey = tmdb id or "norm|year": one title across copies;
-- canon = 1 on the best copy of each dkey (lowest pref, then newest), so unfiltered
-- searches can page in SQL instead of deduping afterwards.
CREATE TABLE trex_categories(kind TEXT NOT NULL, id TEXT NOT NULL, name TEXT NOT NULL, raw TEXT NOT NULL,
  PRIMARY KEY(kind, id));
CREATE TABLE trex_movies(
  stream_id INTEGER PRIMARY KEY, title TEXT NOT NULL, norm TEXT NOT NULL, mkey TEXT NOT NULL, year INTEGER,
  tmdb TEXT, rating REAL, icon TEXT NOT NULL DEFAULT '', added INTEGER NOT NULL DEFAULT 0,
  ext TEXT NOT NULL DEFAULT 'mp4', name TEXT NOT NULL DEFAULT '', pref INTEGER NOT NULL DEFAULT 0,
  dkey TEXT NOT NULL DEFAULT '', canon INTEGER NOT NULL DEFAULT 1);
CREATE INDEX trex_m_canon_added ON trex_movies(canon, added);
CREATE INDEX trex_m_added ON trex_movies(added);
CREATE INDEX trex_m_year ON trex_movies(year, added);
CREATE INDEX trex_m_tmdb ON trex_movies(tmdb);
CREATE INDEX trex_m_mkey ON trex_movies(mkey, year);
CREATE INDEX trex_m_dkey ON trex_movies(dkey, pref, added);
-- Matches the rating sort's ORDER BY exactly (CAM last, best rated, best copy, newest).
-- Narrow covering index for sorting/filtering text-search hits (see Store::trex_search).
CREATE INDEX trex_movies_cover ON trex_movies(stream_id, canon, added, year, pref, rating);
CREATE INDEX trex_m_rating ON trex_movies(canon, (pref >= 2), COALESCE(rating, 0) DESC, pref, added DESC, stream_id DESC);
CREATE TABLE trex_movie_cat(cat_id TEXT NOT NULL, stream_id INTEGER NOT NULL, PRIMARY KEY(cat_id, stream_id)) WITHOUT ROWID;
CREATE INDEX trex_mc_stream ON trex_movie_cat(stream_id);

CREATE TABLE trex_series(
  series_id INTEGER PRIMARY KEY, title TEXT NOT NULL, norm TEXT NOT NULL, mkey TEXT NOT NULL, year INTEGER,
  tmdb TEXT, genre TEXT NOT NULL DEFAULT '', plot TEXT NOT NULL DEFAULT '', cover TEXT NOT NULL DEFAULT '',
  backdrop TEXT NOT NULL DEFAULT '', rating REAL, last_modified INTEGER NOT NULL DEFAULT 0,
  name TEXT NOT NULL DEFAULT '', pref INTEGER NOT NULL DEFAULT 0,
  dkey TEXT NOT NULL DEFAULT '', canon INTEGER NOT NULL DEFAULT 1);
CREATE INDEX trex_s_canon_mod ON trex_series(canon, last_modified);
CREATE INDEX trex_s_mod ON trex_series(last_modified);
CREATE INDEX trex_s_year ON trex_series(year, last_modified);
CREATE INDEX trex_s_tmdb ON trex_series(tmdb);
CREATE INDEX trex_s_mkey ON trex_series(mkey, year);
CREATE INDEX trex_s_dkey ON trex_series(dkey, pref, last_modified);
CREATE INDEX trex_series_cover ON trex_series(series_id, canon, last_modified, year, pref, rating);
CREATE INDEX trex_s_rating ON trex_series(canon, (pref >= 2), COALESCE(rating, 0) DESC, pref, last_modified DESC, series_id DESC);
CREATE TABLE trex_series_cat(cat_id TEXT NOT NULL, series_id INTEGER NOT NULL, PRIMARY KEY(cat_id, series_id)) WITHOUT ROWID;
CREATE INDEX trex_sc_series ON trex_series_cat(series_id);

-- Title search runs on an in-memory index (store/search.rs), not FTS5: measured faster on
-- the Pi and it spares the sync four FTS writes per title.

"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_names() {
        assert_eq!(
            gen_names("SELECT * FROM trex_movies m INDEXED BY trex_movies_cover JOIN trex_series_cat c, trex_episodes e", "b"),
            "SELECT * FROM trex_movies_b m INDEXED BY trex_movies_b_cover JOIN trex_series_cat_b c, trex_episodes e"
        );
        assert_eq!(
            gen_names(
                "CREATE INDEX trex_mc_stream ON trex_movie_cat(stream_id)",
                "a"
            ),
            "CREATE INDEX trex_mc_a_stream ON trex_movie_cat_a(stream_id)"
        );
        assert_eq!(
            gen_names("trex_movies_canon trex_details_cache", "a"),
            "trex_movies_a_canon trex_details_cache"
        );
    }
}
