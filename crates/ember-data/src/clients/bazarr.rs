//! Bazarr REST client and subtitle-search orchestration.
//!
//! Authenticates via the `X-API-KEY` header (never in URL query strings).

use super::jellyfin::{Jellyfin, JellyfinSubtitleStream};
use super::{send_json, send_ok, ClientError, Result};
use crate::config::BazarrConfig;
use crate::text::match_key;
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

const SERVICE: &str = "bazarr";

const DEFAULT_POLL_DELAYS: [Duration; 6] = [
    Duration::from_millis(500),
    Duration::from_millis(700),
    Duration::from_millis(1000),
    Duration::from_millis(1000),
    Duration::from_millis(1000),
    Duration::from_millis(1000),
];

/// Media item metadata used to locate a movie or episode in Bazarr.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BazarrTarget {
    Movie {
        tmdb: Option<String>,
        imdb: Option<String>,
        title: String,
        year: Option<i32>,
    },
    Episode {
        tvdb: Option<String>,
        imdb: Option<String>,
        title: String,
        season: i32,
        episode: i32,
    },
}

/// Result of a Bazarr search-and-download request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BazarrSearchResult {
    /// True if the movie or episode was found in Bazarr's Radarr/Sonarr catalogue.
    pub matched: bool,
    /// Number of language download requests accepted by Bazarr.
    pub requested: usize,
    /// ISO 639-1 codes requested (e.g. ["en", "tr"]).
    pub languages: Vec<String>,
}

/// Combined outcome of Bazarr subtitle download + Jellyfin refresh/poll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubtitleFindOutcome {
    /// False if the item does not exist in Bazarr.
    pub matched: bool,
    /// Languages requested from Bazarr.
    pub requested_languages: Vec<String>,
    /// Newly discovered Jellyfin text subtitle streams after refresh.
    pub added: Vec<JellyfinSubtitleStream>,
    /// Complete list of Jellyfin text subtitle streams after refresh.
    pub all: Vec<JellyfinSubtitleStream>,
}

/// Bazarr API client.
#[derive(Clone)]
pub struct Bazarr {
    http: reqwest::Client,
    base: String,
    api_key: String,
    languages: Vec<String>,
}

impl Bazarr {
    /// `None` when Bazarr is not configured (`url` or `api_key` is empty).
    pub fn new(http: reqwest::Client, cfg: &BazarrConfig) -> Option<Bazarr> {
        let base = cfg.url.trim().trim_end_matches('/').to_string();
        let api_key = cfg.api_key.trim().to_string();
        if base.is_empty() || api_key.is_empty() {
            return None;
        }
        let mut languages: Vec<String> = cfg
            .languages
            .iter()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        if languages.is_empty() {
            languages = vec!["en".into(), "tr".into()];
        }
        Some(Bazarr {
            http,
            base,
            api_key,
            languages,
        })
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.http
            .get(format!("{}{path}", self.base))
            .header("X-API-KEY", &self.api_key)
    }

    fn patch(&self, path: &str) -> reqwest::RequestBuilder {
        self.http
            .patch(format!("{}{path}", self.base))
            .header("X-API-KEY", &self.api_key)
    }

    /// Searches Bazarr for `target` and triggers subtitle downloads for missing (or fallback) languages.
    pub async fn search_and_download(&self, target: &BazarrTarget) -> Result<BazarrSearchResult> {
        self.search_and_download_for(target, None).await
    }

    /// Searches Bazarr for `target`, prioritizing `preferred_lang` (ISO 639-1, e.g. `"tr"`)
    /// when provided.
    pub async fn search_and_download_for(
        &self,
        target: &BazarrTarget,
        preferred_lang: Option<&str>,
    ) -> Result<BazarrSearchResult> {
        match target {
            BazarrTarget::Movie {
                tmdb,
                imdb,
                title,
                year,
            } => {
                self.search_movie(
                    tmdb.as_deref(),
                    imdb.as_deref(),
                    title,
                    *year,
                    preferred_lang,
                )
                .await
            }
            BazarrTarget::Episode {
                tvdb,
                imdb,
                title,
                season,
                episode,
            } => {
                self.search_episode(
                    tvdb.as_deref(),
                    imdb.as_deref(),
                    title,
                    *season,
                    *episode,
                    preferred_lang,
                )
                .await
            }
        }
    }

    async fn search_movie(
        &self,
        tmdb: Option<&str>,
        imdb: Option<&str>,
        title: &str,
        year: Option<i32>,
        preferred_lang: Option<&str>,
    ) -> Result<BazarrSearchResult> {
        let v: Value = send_json(
            SERVICE,
            self.get("/api/movies")
                .query(&[("start", "0"), ("length", "-1")]),
        )
        .await?;
        let data = data_array(&v);
        let found = match_movie(data, tmdb, imdb, title, year);
        let Some(movie) = found else {
            return Ok(unmatched());
        };
        let Some(radarr_id) = movie.get("radarrId").and_then(Value::as_i64) else {
            return Ok(unmatched());
        };
        let targets = missing_targets(movie, &self.languages, preferred_lang);
        self.patch_subtitles(
            "/api/movies/subtitles",
            &[("radarrid", radarr_id.to_string())],
            targets,
        )
        .await
    }

    async fn search_episode(
        &self,
        tvdb: Option<&str>,
        imdb: Option<&str>,
        title: &str,
        season: i32,
        episode: i32,
        preferred_lang: Option<&str>,
    ) -> Result<BazarrSearchResult> {
        let series_val: Value = send_json(
            SERVICE,
            self.get("/api/series")
                .query(&[("start", "0"), ("length", "-1")]),
        )
        .await?;
        let series_data = data_array(&series_val);
        let Some(series) = match_series(series_data, tvdb, imdb, title) else {
            return Ok(unmatched());
        };
        let Some(series_id) = series.get("sonarrSeriesId").and_then(Value::as_i64) else {
            return Ok(unmatched());
        };

        let eps_val: Value = send_json(
            SERVICE,
            self.get("/api/episodes")
                .query(&[("seriesid[]", series_id.to_string())]),
        )
        .await?;
        let eps_data = data_array(&eps_val);
        let Some(ep) = eps_data.iter().find(|e| {
            e.get("season").and_then(Value::as_i64) == Some(i64::from(season))
                && e.get("episode").and_then(Value::as_i64) == Some(i64::from(episode))
        }) else {
            return Ok(unmatched());
        };
        let Some(episode_id) = ep.get("sonarrEpisodeId").and_then(Value::as_i64) else {
            return Ok(unmatched());
        };

        let targets = missing_targets(ep, &self.languages, preferred_lang);
        self.patch_subtitles(
            "/api/episodes/subtitles",
            &[
                ("seriesid", series_id.to_string()),
                ("episodeid", episode_id.to_string()),
            ],
            targets,
        )
        .await
    }

    async fn patch_subtitles(
        &self,
        path: &str,
        base_params: &[(&str, String)],
        targets: Vec<(String, bool, bool)>,
    ) -> Result<BazarrSearchResult> {
        let mut requested = 0usize;
        let mut languages = Vec::new();
        let mut last_err: Option<ClientError> = None;

        for (code2, forced, hi) in targets {
            let mut query: Vec<(&str, String)> = base_params.to_vec();
            query.push(("language", code2.clone()));
            query.push(("forced", forced.to_string()));
            query.push(("hi", hi.to_string()));

            match send_ok(SERVICE, self.patch(path).query(&query)).await {
                Ok(()) => {
                    requested += 1;
                    if !languages.contains(&code2) {
                        languages.push(code2);
                    }
                }
                Err(e @ ClientError::Status { status: 401 | 403, .. }) => return Err(e),
                Err(e) => last_err = Some(e),
            }
        }

        if requested == 0 {
            if let Some(e) = last_err {
                return Err(e);
            }
        }

        Ok(BazarrSearchResult {
            matched: true,
            requested,
            languages,
        })
    }
}

/// Asks Bazarr to download subtitles for `target`, refreshes the Jellyfin item, and polls
/// Jellyfin until at least one new text subtitle stream appears (or poll attempts are exhausted).
pub async fn find_subtitles_via_bazarr(
    bazarr: &Bazarr,
    jf: &Jellyfin,
    item_id: &str,
    target: &BazarrTarget,
) -> Result<SubtitleFindOutcome> {
    find_subtitles_via_bazarr_for(bazarr, jf, item_id, target, None).await
}

/// Like [`find_subtitles_via_bazarr`], prioritizing `preferred_lang` (ISO 639-1) when provided.
pub async fn find_subtitles_via_bazarr_for(
    bazarr: &Bazarr,
    jf: &Jellyfin,
    item_id: &str,
    target: &BazarrTarget,
    preferred_lang: Option<&str>,
) -> Result<SubtitleFindOutcome> {
    find_subtitles_via_bazarr_with_delays_for(
        bazarr,
        jf,
        item_id,
        target,
        preferred_lang,
        &DEFAULT_POLL_DELAYS,
    )
    .await
}

/// Same as [`find_subtitles_via_bazarr`], with caller-provided poll delays (for unit tests).
pub async fn find_subtitles_via_bazarr_with_delays(
    bazarr: &Bazarr,
    jf: &Jellyfin,
    item_id: &str,
    target: &BazarrTarget,
    delays: &[Duration],
) -> Result<SubtitleFindOutcome> {
    find_subtitles_via_bazarr_with_delays_for(bazarr, jf, item_id, target, None, delays).await
}

async fn find_subtitles_via_bazarr_with_delays_for(
    bazarr: &Bazarr,
    jf: &Jellyfin,
    item_id: &str,
    target: &BazarrTarget,
    preferred_lang: Option<&str>,
    delays: &[Duration],
) -> Result<SubtitleFindOutcome> {
    let existing = jf.text_subtitles(item_id).await.unwrap_or_default();
    let existing_indices: HashSet<i64> = existing.iter().map(|s| s.index).collect();

    let res = bazarr.search_and_download_for(target, preferred_lang).await?;
    if !res.matched {
        return Ok(SubtitleFindOutcome {
            matched: false,
            requested_languages: Vec::new(),
            added: Vec::new(),
            all: existing,
        });
    }

    let _ = jf.refresh_item(item_id).await;

    let mut all = existing;
    let mut added = Vec::new();
    for delay in delays {
        tokio::time::sleep(*delay).await;
        if let Ok(streams) = jf.text_subtitles(item_id).await {
            let new_streams: Vec<JellyfinSubtitleStream> = streams
                .iter()
                .filter(|s| !existing_indices.contains(&s.index))
                .cloned()
                .collect();
            all = streams;
            if !new_streams.is_empty() {
                added = new_streams;
                break;
            }
        }
    }

    Ok(SubtitleFindOutcome {
        matched: true,
        requested_languages: res.languages,
        added,
        all,
    })
}

fn unmatched() -> BazarrSearchResult {
    BazarrSearchResult {
        matched: false,
        requested: 0,
        languages: Vec::new(),
    }
}

fn data_array(v: &Value) -> &[Value] {
    v.get("data")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn json_id(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn json_year(v: Option<&Value>) -> Option<i32> {
    match v {
        Some(Value::Number(n)) => n.as_i64().and_then(|y| i32::try_from(y).ok()),
        Some(Value::String(s)) => s.trim().parse::<i32>().ok(),
        _ => None,
    }
}

fn match_movie<'a>(
    data: &'a [Value],
    tmdb: Option<&str>,
    imdb: Option<&str>,
    title: &str,
    year: Option<i32>,
) -> Option<&'a Value> {
    if let Some(t) = tmdb.filter(|s| !s.is_empty()) {
        if let Some(m) = data
            .iter()
            .find(|m| json_id(m.get("tmdbId")).as_deref() == Some(t))
        {
            return Some(m);
        }
    }
    if let Some(i) = imdb.filter(|s| !s.is_empty()) {
        if let Some(m) = data.iter().find(|m| {
            m.get("imdbId")
                .and_then(Value::as_str)
                .is_some_and(|v| v.eq_ignore_ascii_case(i))
        }) {
            return Some(m);
        }
    }
    let key = match_key(title);
    if key.is_empty() {
        return None;
    }
    data.iter().find(|m| {
        let m_title = m.get("title").and_then(Value::as_str).unwrap_or("");
        if match_key(m_title) != key {
            return false;
        }
        match (year, json_year(m.get("year"))) {
            (Some(y1), Some(y2)) => y1 == y2,
            _ => true,
        }
    })
}

fn match_series<'a>(
    data: &'a [Value],
    tvdb: Option<&str>,
    imdb: Option<&str>,
    title: &str,
) -> Option<&'a Value> {
    if let Some(t) = tvdb.filter(|s| !s.is_empty()) {
        if let Some(s) = data
            .iter()
            .find(|s| json_id(s.get("tvdbId")).as_deref() == Some(t))
        {
            return Some(s);
        }
    }
    if let Some(i) = imdb.filter(|s| !s.is_empty()) {
        if let Some(s) = data.iter().find(|s| {
            s.get("imdbId")
                .and_then(Value::as_str)
                .is_some_and(|v| v.eq_ignore_ascii_case(i))
        }) {
            return Some(s);
        }
    }
    let key = match_key(title);
    if key.is_empty() {
        return None;
    }
    data.iter().find(|s| {
        s.get("title")
            .and_then(Value::as_str)
            .is_some_and(|t| match_key(t) == key)
    })
}

fn missing_targets(
    item: &Value,
    fallback: &[String],
    preferred_lang: Option<&str>,
) -> Vec<(String, bool, bool)> {
    let from_missing: Vec<(String, bool, bool)> = item
        .get("missing_subtitles")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| {
                    let code2 = m.get("code2").and_then(Value::as_str)?.trim();
                    if code2.is_empty() {
                        return None;
                    }
                    let forced = m.get("forced").and_then(Value::as_bool).unwrap_or(false);
                    let hi = m.get("hi").and_then(Value::as_bool).unwrap_or(false);
                    Some((code2.to_string(), forced, hi))
                })
                .collect()
        })
        .unwrap_or_default();

    let mut targets = if !from_missing.is_empty() {
        from_missing
    } else {
        fallback
            .iter()
            .map(|lang| (lang.clone(), false, false))
            .collect()
    };

    if let Some(pref) = preferred_lang.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(pos) = targets.iter().position(|(c, _, _)| c.eq_ignore_ascii_case(pref)) {
            let item = targets.remove(pos);
            targets.insert(0, item);
        } else {
            targets.insert(0, (pref.to_ascii_lowercase(), false, false));
        }
    }

    targets
}
