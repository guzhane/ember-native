//! Xtream Codes `player_api.php` client (the Trex VOD + Live TV provider).
//!
//! Credentials travel in the query string and in stream paths, so URLs from here are never
//! logged; errors are already masked.

use super::{retry, send_json, ClientError, Result};
use crate::catalogue::LiveStream;
use crate::config::XtreamConfig;
use crate::model::Kind;
use crate::store::write::TrexEpisodeRow;
use crate::store::{now, Store, DETAILS_TTL};
use crate::text::{fileinfo_probe, tmdb_size};
use serde_json::Value;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

const SERVICE: &str = "xtream";

/// Xtream API client.
#[derive(Clone)]
pub struct Xtream {
    http: reqwest::Client,
    base: String,
    user: String,
    pass: String,
    /// Delay unit between retries (3 attempts in all); shortened in tests.
    pub retry_backoff: Duration,
    /// Consecutive failed details fetches; after [`Xtream::MAX_FAILS`] the cached-details
    /// helpers stop asking (cached copies only) until [`Xtream::reset_failures`].
    fails: Arc<AtomicU32>,
}

/// What a stream URL points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Movie,
    Episode,
    Live,
}

impl Xtream {
    /// `None` when the provider is not configured.
    pub fn new(http: reqwest::Client, cfg: &XtreamConfig) -> Option<Xtream> {
        if cfg.base_url.is_empty() || cfg.username.is_empty() || cfg.password.is_empty() {
            return None;
        }
        Some(Xtream {
            http,
            base: cfg.base_url.trim_end_matches('/').to_string(),
            user: cfg.username.clone(),
            pass: cfg.password.clone(),
            retry_backoff: Duration::from_secs(2),
            fails: Arc::new(AtomicU32::new(0)),
        })
    }

    /// One `player_api.php` call (3 attempts on transient errors).
    pub async fn api(&self, action: &str, extra: &[(&str, &str)]) -> Result<Value> {
        self.api_as(action, extra).await
    }

    /// [`Xtream::api`] decoded into `T` (fields `T` does not have are skipped, not stored).
    pub async fn api_as<T: serde::de::DeserializeOwned>(
        &self,
        action: &str,
        extra: &[(&str, &str)],
    ) -> Result<T> {
        let url = format!("{}/player_api.php", self.base);
        retry(3, self.retry_backoff, || {
            let mut q: Vec<(&str, &str)> = vec![
                ("username", &self.user),
                ("password", &self.pass),
                ("action", action),
            ];
            q.extend_from_slice(extra);
            send_json(SERVICE, self.http.get(&url).query(&q))
        })
        .await
    }

    pub async fn vod_categories(&self) -> Result<Value> {
        self.api("get_vod_categories", &[]).await
    }

    pub async fn series_categories(&self) -> Result<Value> {
        self.api("get_series_categories", &[]).await
    }

    pub async fn live_categories(&self) -> Result<Value> {
        self.api("get_live_categories", &[]).await
    }

    /// Movies of one category (all when `None`).
    pub async fn vod_streams(&self, category: Option<&str>) -> Result<Value> {
        match category {
            Some(c) => self.api("get_vod_streams", &[("category_id", c)]).await,
            None => self.api("get_vod_streams", &[]).await,
        }
    }

    /// Series of one category (all when `None`).
    pub async fn series(&self, category: Option<&str>) -> Result<Value> {
        match category {
            Some(c) => self.api("get_series", &[("category_id", c)]).await,
            None => self.api("get_series", &[]).await,
        }
    }

    /// Live channels of one category (all when `None`), parsed straight into the few fields
    /// the grid uses (see [`LiveStream`]).
    pub async fn live_streams(&self, category: Option<&str>) -> Result<Vec<LiveStream>> {
        let extra: &[(&str, &str)] = match category {
            Some(c) => &[("category_id", c)],
            None => &[],
        };
        self.api_as("get_live_streams", extra).await
    }

    /// `get_short_epg` for one live stream: what is on now and the next `limit` programmes,
    /// titles and descriptions base64 (see [`crate::epg::parse_listings`]). A stream without
    /// its own guide id answers with an empty list.
    pub async fn short_epg(&self, stream_id: i64, limit: u32) -> Result<Value> {
        let (sid, lim) = (stream_id.to_string(), limit.to_string());
        self.api("get_short_epg", &[("stream_id", &sid), ("limit", &lim)])
            .await
    }

    pub async fn vod_info(&self, vod_id: &str) -> Result<Value> {
        self.api("get_vod_info", &[("vod_id", vod_id)]).await
    }

    pub async fn series_info(&self, series_id: &str) -> Result<Value> {
        self.api("get_series_info", &[("series_id", series_id)])
            .await
    }

    /// Failed details fetches in a row before the cached helpers give up (the nightly job's
    /// rule: an unreachable provider must not stall a whole sync on per-title timeouts).
    pub const MAX_FAILS: u32 = 2;

    /// Lets the cached-details helpers ask the provider again (start of a sync, Info request).
    pub fn reset_failures(&self) {
        self.fails.store(0, Ordering::Relaxed);
    }

    fn gave_up(&self) -> bool {
        self.fails.load(Ordering::Relaxed) >= Xtream::MAX_FAILS
    }

    fn note<T>(&self, r: &Result<T>) {
        match r {
            Ok(_) => self.fails.store(0, Ordering::Relaxed),
            Err(e) if e.is_transient() => {
                self.fails.fetch_add(1, Ordering::Relaxed);
            }
            Err(_) => {}
        }
    }

    fn skipped() -> ClientError {
        ClientError::Network {
            service: SERVICE,
            message: "provider unavailable; skipped".into(),
        }
    }

    /// `get_vod_info` through the 7-day cache in `ember.db`. On a provider failure an older
    /// cached copy is returned when there is one.
    pub async fn vod_info_cached(&self, store: &mut Store, vod_id: &str) -> Result<Value> {
        let cached = store.trex_details("movie", vod_id).ok().flatten();
        if let Some((fetched, v)) = &cached {
            if now() - fetched < DETAILS_TTL {
                return Ok(v.clone());
            }
        }
        if self.gave_up() {
            return cached.map(|(_, v)| v).ok_or_else(Xtream::skipped);
        }
        let r = self.vod_info(vod_id).await;
        self.note(&r);
        match r {
            Ok(d) => {
                let info = match d.get("info") {
                    Some(Value::Object(m)) => Value::Object(m.clone()),
                    // Some servers answer [] for titles without metadata: cache that as "nothing".
                    Some(Value::Array(_)) => Value::Object(Default::default()),
                    _ => {
                        return Err(ClientError::Decode {
                            service: SERVICE,
                            message: "get_vod_info without info".into(),
                        })
                    }
                };
                let _ = store.put_trex_details("movie", vod_id, &info, None);
                Ok(info)
            }
            Err(e) => cached.map(|(_, v)| v).ok_or(e),
        }
    }

    /// `get_series_info` through the 7-day cache; also refreshes the show's episode list.
    pub async fn series_info_cached(&self, store: &mut Store, series_id: &str) -> Result<Value> {
        let cached = store.trex_details("show", series_id).ok().flatten();
        if let Some((fetched, v)) = &cached {
            if now() - fetched < DETAILS_TTL {
                return Ok(v.clone());
            }
        }
        if self.gave_up() {
            return cached.map(|(_, v)| v).ok_or_else(Xtream::skipped);
        }
        let r = self.series_info(series_id).await;
        self.note(&r);
        match r {
            Ok(d) => {
                let (info, eps) = parse_series_info(&d);
                let _ = store.put_trex_details("show", series_id, &info, Some(&eps));
                Ok(info)
            }
            Err(e) => cached.map(|(_, v)| v).ok_or(e),
        }
    }

    /// Playable URL. **Contains the credentials**: hand it to the player only, and mask it
    /// with [`crate::mask::mask_url`] before it goes anywhere near a log.
    pub fn stream_url(&self, kind: StreamKind, id: &str, ext: &str) -> String {
        let (path, ext) = match kind {
            StreamKind::Movie => ("movie", if ext.is_empty() { "mp4" } else { ext }),
            StreamKind::Episode => ("series", if ext.is_empty() { "mp4" } else { ext }),
            StreamKind::Live => ("live", if ext.is_empty() { "ts" } else { ext }),
        };
        format!(
            "{}/{path}/{}/{}/{id}.{ext}",
            self.base,
            crate::mask::percent_encode(&self.user),
            crate::mask::percent_encode(&self.pass)
        )
    }

    /// [`Xtream::stream_url`] for a VOD [`Kind`] (`Movie` or `Episode`).
    pub fn vod_url(&self, kind: Kind, id: &str, ext: &str) -> String {
        self.stream_url(
            if kind == Kind::Episode {
                StreamKind::Episode
            } else {
                StreamKind::Movie
            },
            id,
            ext,
        )
    }
}

fn int(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) as i64,
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0) as i64,
        _ => 0,
    }
}

/// Splits a `get_series_info` response into the show's `info` object and its episodes, one
/// per (season, episode number): the provider lists some episodes twice, the first copy wins.
pub fn parse_series_info(d: &Value) -> (Value, Vec<TrexEpisodeRow>) {
    let info = match d.get("info") {
        Some(Value::Object(m)) => Value::Object(m.clone()),
        _ => Value::Object(Default::default()),
    };
    let mut seasons: Vec<(String, &Vec<Value>)> = Vec::new();
    match d.get("episodes") {
        Some(Value::Object(m)) => {
            for (k, v) in m {
                if let Some(list) = v.as_array() {
                    seasons.push((k.clone(), list));
                }
            }
        }
        // Some servers return a list of season lists.
        Some(Value::Array(a)) => {
            for (i, v) in a.iter().enumerate() {
                if let Some(list) = v.as_array() {
                    seasons.push(((i + 1).to_string(), list));
                }
            }
        }
        _ => {}
    }
    let strip = regex_lite::Regex::new(r"^.*?S\d+E\d+\s*-\s*").unwrap();
    let mut out: Vec<TrexEpisodeRow> = Vec::new();
    for (season_key, list) in seasons {
        let season_default = season_key.parse::<i64>().unwrap_or(0);
        for e in list {
            let id = match e.get("id") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Number(n)) => n.to_string(),
                _ => continue,
            };
            let season = match int(e.get("season")) {
                0 => season_default,
                s => s,
            } as i32;
            let num = int(e.get("episode_num")) as i32;
            if num > 0 && out.iter().any(|o| o.season == season && o.episode == num) {
                continue;
            }
            let ei = e
                .get("info")
                .filter(|i| i.is_object())
                .cloned()
                .unwrap_or(Value::Null);
            let raw_title = e.get("title").and_then(|t| t.as_str()).unwrap_or("").trim();
            let title = strip.replace(raw_title, "").trim().to_string();
            out.push(TrexEpisodeRow {
                id,
                season,
                episode: num,
                title: if title.is_empty() {
                    raw_title.to_string()
                } else {
                    title
                },
                plot: ei
                    .get("plot")
                    .and_then(|p| p.as_str())
                    .unwrap_or("")
                    .to_string(),
                thumb: tmdb_size(
                    ei.get("movie_image").and_then(|p| p.as_str()).unwrap_or(""),
                    "w300",
                ),
                duration_secs: int(ei.get("duration_secs")).max(int(e.get("duration_secs"))),
                ext: e
                    .get("container_extension")
                    .and_then(|x| x.as_str())
                    .filter(|x| !x.is_empty())
                    .unwrap_or("mp4")
                    .to_string(),
                fileinfo: fileinfo_probe(&ei),
            });
        }
    }
    out.sort_by_key(|e| (e.season, e.episode));
    (info, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_series_info_shapes() {
        let d = json!({"info": {"name": "Dark"}, "episodes": {
        "1": [
            {"id": "11", "episode_num": 2, "title": "Dark S01E02 - Lies", "container_extension": "mkv", "info": {"duration_secs": 3000}},
            {"id": "10", "episode_num": "1", "title": "Secrets", "info": {"video": {"width": 1920}}},
            {"id": "99", "episode_num": 1, "title": "dupe"}
        ]}});
        let (info, eps) = parse_series_info(&d);
        assert_eq!(info["name"], "Dark");
        assert_eq!(eps.len(), 2);
        assert_eq!(
            (eps[0].id.as_str(), eps[0].episode, eps[0].fileinfo.as_str()),
            ("10", 1, "1080p")
        );
        assert_eq!(
            (
                eps[1].title.as_str(),
                eps[1].ext.as_str(),
                eps[1].duration_secs
            ),
            ("Lies", "mkv", 3000)
        );
        let (_, eps) =
            parse_series_info(&json!({"episodes": [[{"id": 5, "episode_num": 1}]], "info": []}));
        assert_eq!((eps[0].id.as_str(), eps[0].season), ("5", 1));
    }

    #[test]
    fn stream_urls_encode_credentials() {
        let cfg = XtreamConfig {
            base_url: "http://h:8080/".into(),
            username: "a b".into(),
            password: "p/w".into(),
            ..Default::default()
        };
        let x = Xtream::new(reqwest::Client::new(), &cfg).unwrap();
        let u = x.stream_url(StreamKind::Movie, "7", "mkv");
        assert_eq!(u, "http://h:8080/movie/a%20b/p%2Fw/7.mkv");
        assert_eq!(
            crate::mask::mask_url(&u),
            "http://h:8080/movie/***/***/7.mkv"
        );
        assert!(x
            .stream_url(StreamKind::Live, "3", "")
            .ends_with("/live/a%20b/p%2Fw/3.ts"));
    }
}
