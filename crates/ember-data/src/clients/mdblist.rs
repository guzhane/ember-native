//! MDBList ratings (IMDb, Rotten Tomatoes critics/audience) plus runtime, genres, plot and
//! backdrop, cached 7 days in `ember.db`. The free tier allows 1000 requests a day; we stop at
//! 900 to leave headroom. A 404 is cached too, so unknown titles are not asked again daily.

use super::{net_err, ClientError, Result};
use crate::model::Kind;
use crate::store::{now, Store, DETAILS_TTL};
use serde_json::{json, Value};

const SERVICE: &str = "mdblist";
/// Requests per day we allow ourselves.
pub const DAILY_CAP: i64 = 900;
/// `meta` key: unix time before which no live request is sent (the circuit breaker).
pub const BLOCK_KEY: &str = "mdblist_block_until";
/// Pause after a rejected key (401/403): the owner has to fix the config; check a few times a
/// day rather than spend the budget on every title.
pub const BLOCK_AUTH: i64 = 6 * 3600;
/// Pause after a network failure or a 5xx: the rest of this pass, not the day.
pub const BLOCK_NETWORK: i64 = 15 * 60;
/// Longest pause a `Retry-After` may ask for.
const BLOCK_MAX: i64 = 2 * 86400;

/// Ids to look a title up by, tried in order (IMDb, TMDb, TVDb for shows).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LookupIds {
    pub imdb: Option<String>,
    pub tmdb: Option<String>,
    pub tvdb: Option<String>,
}

/// MDBList client.
#[derive(Clone)]
pub struct Mdblist {
    http: reqwest::Client,
    base: String,
    key: String,
}

fn pct(v: Option<&Value>) -> String {
    match v.and_then(|x| x.as_f64().or_else(|| x.as_str()?.parse().ok())) {
        Some(f) if f > 0.0 => format!("{}%", f.round() as i64),
        _ => String::new(),
    }
}

/// The fields Ember shows, from a raw MDBList response.
pub fn extract(d: &Value) -> Value {
    let mut r = serde_json::Map::new();
    for x in d
        .get("ratings")
        .and_then(|r| r.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[])
    {
        if let Some(src) = x.get("source").and_then(|s| s.as_str()) {
            r.insert(
                src.to_string(),
                x.get("value").cloned().unwrap_or(Value::Null),
            );
        }
    }
    let imdb = match r
        .get("imdb")
        .and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
    {
        Some(f) if f > 0.0 => format!("{f:.1}"),
        _ => String::new(),
    };
    json!({
        "imdb": imdb,
        "rt": pct(r.get("tomatoes")),
        "aud": pct(r.get("popcorn")),
        "runtime": d.get("runtime").and_then(|v| v.as_i64()).unwrap_or(0),
        "genres": d.get("genres").and_then(|g| g.as_array()).map(|a| a.iter()
            .filter_map(|g| g.get("title").and_then(|t| t.as_str()).or_else(|| g.as_str()).map(str::to_string))
            .collect::<Vec<_>>()).unwrap_or_default(),
        "plot": d.get("description").and_then(|v| v.as_str()).unwrap_or(""),
        "backdrop": d.get("backdrop").and_then(|v| v.as_str()).unwrap_or(""),
        "poster": d.get("poster").and_then(|v| v.as_str()).unwrap_or(""),
        "ids": d.get("ids").cloned().unwrap_or(Value::Null),
        "title": d.get("title").cloned().unwrap_or(Value::Null),
        "year": d.get("year").cloned().unwrap_or(Value::Null),
    })
}

fn today() -> String {
    let (y, m, d) = crate::text::civil_from_days(now() / 86400);
    format!("{y:04}-{m:02}-{d:02}")
}

/// One live request's outcome.
enum Fetched {
    Found(Value),
    NotFound,
    /// HTTP 429, with the server's `Retry-After` in seconds when it sent one.
    Limited(Option<i64>),
}

/// Start of the next UTC day (MDBList's daily budget and ours roll over then).
fn next_day(now: i64) -> i64 {
    (now.div_euclid(86400) + 1) * 86400
}

/// `Retry-After` as seconds: either delta-seconds or an HTTP date.
fn retry_after(h: Option<&reqwest::header::HeaderValue>, now: i64) -> Option<i64> {
    let v = h?.to_str().ok()?.trim();
    if let Ok(n) = v.parse::<i64>() {
        return Some(n.max(0));
    }
    httpdate(v).map(|t| (t - now).max(0))
}

/// RFC 7231 IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`) to unix seconds.
fn httpdate(v: &str) -> Option<i64> {
    let p: Vec<&str> = v.split_whitespace().collect();
    if p.len() != 6 || p[5] != "GMT" {
        return None;
    }
    let mon = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|m| *m == p[2])?
        + 1;
    let iso = format!("{}-{mon:02}-{:0>2}T{}Z", p[3], p[1], p[4]);
    crate::text::parse_iso8601(&iso)
}

impl Mdblist {
    /// `None` without an API key. `base` is `https://api.mdblist.com` outside tests.
    pub fn new(http: reqwest::Client, api_key: &str) -> Option<Mdblist> {
        Mdblist::with_base(http, api_key, "https://api.mdblist.com")
    }

    pub fn with_base(http: reqwest::Client, api_key: &str, base: &str) -> Option<Mdblist> {
        (!api_key.is_empty()).then(|| Mdblist {
            http,
            base: base.trim_end_matches('/').to_string(),
            key: api_key.to_string(),
        })
    }

    /// One live request: `Ok(None)` on 404.
    pub async fn fetch(&self, kind: Kind, src: &str, id: &str) -> Result<Option<Value>> {
        match self.get(kind, src, id).await? {
            Fetched::Found(v) => Ok(Some(v)),
            Fetched::NotFound => Ok(None),
            Fetched::Limited(_) => Err(ClientError::Status {
                service: SERVICE,
                status: 429,
            }),
        }
    }

    /// Resolves an IMDb ID (`tt...`) from a TMDb ID via MDBList.
    pub async fn resolve_imdb(&self, kind: Kind, tmdb: &str) -> Result<Option<String>> {
        let Some(v) = self.fetch(kind, "tmdb", tmdb).await? else {
            return Ok(None);
        };
        Ok(v.get("ids")
            .and_then(|i| i.get("imdb"))
            .and_then(Value::as_str)
            .filter(|s| s.starts_with("tt"))
            .map(str::to_string))
    }

    async fn get(&self, kind: Kind, src: &str, id: &str) -> Result<Fetched> {
        let k = if kind == Kind::Movie { "movie" } else { "show" };
        let resp = self
            .http
            .get(format!("{}/{src}/{k}/{id}", self.base))
            .query(&[("apikey", self.key.as_str())])
            .send()
            .await
            .map_err(|e| net_err(SERVICE, e))?;
        match resp.status().as_u16() {
            404 => Ok(Fetched::NotFound),
            429 => Ok(Fetched::Limited(retry_after(
                resp.headers().get(reqwest::header::RETRY_AFTER),
                now(),
            ))),
            s if !(200..300).contains(&s) => Err(ClientError::Status {
                service: SERVICE,
                status: s,
            }),
            _ => {
                let v: Value = resp.json().await.map_err(|e| ClientError::Decode {
                    service: SERVICE,
                    message: e.without_url().to_string(),
                })?;
                Ok(Fetched::Found(extract(&v)))
            }
        }
    }

    /// Unix time until which live requests are paused, if they are.
    pub fn blocked_until(store: &Store) -> Option<i64> {
        store
            .meta(BLOCK_KEY)
            .ok()
            .flatten()
            .and_then(|v| v.parse::<i64>().ok())
            .filter(|&t| t > now())
    }

    /// Stop live requests until `until` (never shortening a longer pause already set).
    fn block(store: &Store, until: i64, why: &str) {
        if Mdblist::blocked_until(store).is_some_and(|t| t >= until) {
            return;
        }
        eprintln!(
            "ember sync: mdblist: {why}; no requests for {} min",
            (until - now()).max(0) / 60
        );
        let _ = store.set_meta(BLOCK_KEY, &until.to_string());
    }

    /// Cached lookup with the daily budget: a fresh cache hit wins; otherwise the first id
    /// MDBList knows is fetched and cached (404s too). On failure or an exhausted budget the
    /// stale cached copy is returned when there is one.
    ///
    /// Circuit breaker: a 429 pauses live requests until its `Retry-After` (else the next UTC
    /// day), a rejected key (401/403) for [`BLOCK_AUTH`], a network failure or 5xx for
    /// [`BLOCK_NETWORK`]; meanwhile lookups answer from the cache without spending budget.
    pub async fn lookup(
        &self,
        store: &Store,
        kind: Kind,
        ids: &LookupIds,
    ) -> Result<Option<Value>> {
        let k = if kind == Kind::Movie { "movie" } else { "show" };
        let mut cands: Vec<(&str, String)> = Vec::new();
        if let Some(i) = ids.imdb.as_deref().filter(|i| i.starts_with("tt")) {
            cands.push(("imdb", i.to_string()));
        }
        if let Some(t) = ids.tmdb.as_deref().filter(|t| !t.is_empty() && *t != "0") {
            cands.push(("tmdb", t.to_string()));
        }
        if let Some(t) = ids
            .tvdb
            .as_deref()
            .filter(|t| !t.is_empty() && *t != "0" && kind != Kind::Movie)
        {
            cands.push(("tvdb", t.to_string()));
        }
        let parse = |d: Option<String>| d.and_then(|d| serde_json::from_str::<Value>(&d).ok());
        let mut stale: Option<Value> = None;
        for (src, v) in &cands {
            if let Ok(Some((fetched, status, data))) = store.mdblist_get(&format!("{k}:{src}:{v}"))
            {
                if status == 200 {
                    if now() - fetched < DETAILS_TTL {
                        return Ok(parse(data));
                    }
                    stale = stale.or(parse(data));
                }
            }
        }
        let day = today();
        for (src, v) in &cands {
            let key = format!("{k}:{src}:{v}");
            if let Ok(Some((fetched, 404, _))) = store.mdblist_get(&key) {
                if now() - fetched < DETAILS_TTL {
                    continue;
                }
            }
            if Mdblist::blocked_until(store).is_some()
                || store.mdblist_used(&day).unwrap_or(0) >= DAILY_CAP
            {
                return Ok(stale);
            }
            let _ = store.mdblist_use(&day);
            match self.get(kind, src, v).await {
                Ok(Fetched::Found(d)) => {
                    let _ = store.mdblist_put(&key, 200, Some(&d.to_string()));
                    return Ok(Some(d));
                }
                Ok(Fetched::NotFound) => {
                    let _ = store.mdblist_put(&key, 404, None);
                }
                Ok(Fetched::Limited(after)) => {
                    let t = now();
                    let until = match after {
                        Some(a) => t + a.clamp(60, BLOCK_MAX),
                        None => next_day(t),
                    };
                    Mdblist::block(store, until, "rate limited (HTTP 429)");
                    return Ok(stale);
                }
                Err(e) => {
                    let pause = match e.status() {
                        Some(401 | 403) => BLOCK_AUTH,
                        Some(s) if s >= 500 => BLOCK_NETWORK,
                        Some(_) => 0,
                        None if matches!(e, ClientError::Network { .. }) => BLOCK_NETWORK,
                        None => 0,
                    };
                    if pause > 0 {
                        Mdblist::block(store, now() + pause, &e.to_string());
                    }
                    return if stale.is_some() { Ok(stale) } else { Err(e) };
                }
            }
        }
        Ok(stale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_ratings() {
        let d = json!({"ratings": [{"source": "imdb", "value": 7.84}, {"source": "tomatoes", "value": 91},
            {"source": "popcorn", "value": null}], "runtime": 148, "genres": [{"title": "Sci-Fi"}], "description": "Dreams."});
        let e = extract(&d);
        assert_eq!(
            (e["imdb"].as_str(), e["rt"].as_str(), e["aud"].as_str()),
            (Some("7.8"), Some("91%"), Some(""))
        );
        assert_eq!(e["genres"][0], "Sci-Fi");
        assert_eq!(e["runtime"], 148);
    }

    #[test]
    fn retry_after_forms() {
        let h = |v: &str| reqwest::header::HeaderValue::from_str(v).unwrap();
        assert_eq!(retry_after(Some(&h("120")), 0), Some(120));
        let t = crate::text::parse_iso8601("2026-11-30T12:00:00Z").unwrap();
        assert_eq!(
            retry_after(Some(&h("Mon, 30 Nov 2026 12:05:00 GMT")), t),
            Some(300)
        );
        assert_eq!(retry_after(Some(&h("soon")), 0), None);
        assert_eq!(retry_after(None, 0), None);
        assert_eq!(next_day(86400 * 3 + 5), 86400 * 4);
    }

    #[test]
    fn today_is_iso() {
        let t = today();
        assert_eq!(t.len(), 10);
        assert!(t.starts_with("20"));
    }
}
