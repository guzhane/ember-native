//! Jellyfin REST client: library items, Next Up, Resume, seasons/episodes, played state,
//! playback reporting and stream URLs.
//!
//! Routes: the 10.9+ ones first (`/Items?userId=`, `/UserItems/Resume`,
//! `/UserPlayedItems/{id}`); on a 404 the legacy `/Users/{userId}/…` twins (10.8 and older, kept
//! deprecated through 10.10) are tried, and whichever answered is remembered for the session.
//! Once the modern routes have worked, a 404 is a real "not found" and is not retried.
//! `/Shows/NextUp`, `/Shows/{id}/Seasons|Episodes` are the same in both and take `?userId=`.
//! Positions are in ticks (10 000 000 per second).
//! The token goes in the `Authorization: MediaBrowser … Token="…"` header, never in a URL.

use super::{send_json, send_ok, Result};
use crate::config::JellyfinConfig;
use crate::store::write::{JellyfinEpisodeRow, JellyfinItemRow};
use crate::text::{fileinfo_jellyfin, parse_iso8601};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

const SERVICE: &str = "jellyfin";
/// Ticks per second.
pub const TICKS: i64 = 10_000_000;

const ITEM_FIELDS: &str = "ProviderIds,Overview,Genres,DateCreated,MediaStreams,People,ChildCount,SortName,ProductionYear";
const EPISODE_FIELDS: &str = "Overview,MediaStreams,DateCreated";

/// Jellyfin client for one user.
#[derive(Clone)]
pub struct Jellyfin {
    http: reqwest::Client,
    base: String,
    token: String,
    user_id: String,
    device_id: String,
    /// Which route family the server answered ([`Routes`] as u8), shared by clones.
    routes: Arc<AtomicU8>,
}

/// Route family in use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Routes {
    /// Not known yet (no user-scoped call has succeeded).
    Unknown = 0,
    /// Jellyfin 10.9+: `/Items?userId=`, `/UserItems/Resume`, `/UserPlayedItems/{id}`.
    Modern = 1,
    /// Older servers: `/Users/{userId}/Items`, `…/Items/Resume`, `…/PlayedItems/{id}`.
    Legacy = 2,
}

/// One library (user view) from `/UserViews`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JellyfinView {
    pub id: String,
    pub name: String,
    /// `movies`, `tvshows`, `boxsets`, … (empty for mixed folders).
    pub collection_type: String,
}

/// One text subtitle stream on a Jellyfin media item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JellyfinSubtitleStream {
    pub index: i64,
    pub lang: String,
    pub title: String,
    pub codec: String,
    pub is_external: bool,
}

/// A playback report for `/Sessions/Playing*`.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackReport {
    pub item_id: String,
    pub position_secs: f64,
    pub paused: bool,
    /// Ties start/progress/stop together; any stable string per playback.
    pub play_session_id: String,
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn i(v: &Value, k: &str) -> i64 {
    v.get(k)
        .and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f as i64)))
        .unwrap_or(0)
}

fn opt(v: String) -> Option<String> {
    (!v.is_empty()).then_some(v)
}

impl Jellyfin {
    /// `None` when Jellyfin is not configured.
    pub fn new(http: reqwest::Client, cfg: &JellyfinConfig) -> Option<Jellyfin> {
        if cfg.url.is_empty() || cfg.token.is_empty() || cfg.user_id.is_empty() {
            return None;
        }
        let host = std::env::var("HOSTNAME").unwrap_or_else(|_| "ember".into());
        Some(Jellyfin {
            http,
            base: cfg.url.trim_end_matches('/').to_string(),
            token: cfg.token.clone(),
            user_id: cfg.user_id.clone(),
            device_id: format!("ember-native-{}", crate::art::stem(&host)),
            routes: Arc::new(AtomicU8::new(Routes::Unknown as u8)),
        })
    }

    /// `Authorization` header value. Pass it to the player (mpv `http-header-fields`) with
    /// [`Jellyfin::stream_url`]; it holds the token, so never log it.
    pub fn auth_header(&self) -> String {
        format!(
            r#"MediaBrowser Client="Ember", Device="ember-native", DeviceId="{}", Version="{}", Token="{}""#,
            self.device_id,
            env!("CARGO_PKG_VERSION"),
            self.token
        )
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.http
            .get(format!("{}{path}", self.base))
            .header("Authorization", self.auth_header())
    }

    fn post(&self, path: &str) -> reqwest::RequestBuilder {
        self.http
            .post(format!("{}{path}", self.base))
            .header("Authorization", self.auth_header())
    }

    /// The server base URL in use (may differ from the config after [`Jellyfin::resolve`]).
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Checks that `base` is a Jellyfin server (`/System/Info/Public`) and returns its version.
    /// A configured URL without a port that answers with something else (the owner's
    /// `http://<ip>` serves another web app on port 80) is retried on Jellyfin's default
    /// port 8096, and the working base is kept for this session.
    pub async fn resolve(&mut self) -> Result<String> {
        let mut last = None;
        for base in candidate_bases(&self.base) {
            match self.public_info(&base).await {
                Ok(version) => {
                    self.base = base;
                    return Ok(version);
                }
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or(super::ClientError::Auth("jellyfin: no server".into())))
    }

    async fn public_info(&self, base: &str) -> Result<String> {
        let v: Value =
            send_json(SERVICE, self.http.get(format!("{base}/System/Info/Public"))).await?;
        let product = v.get("ProductName").and_then(|p| p.as_str()).unwrap_or("");
        if !product.to_ascii_lowercase().contains("jellyfin") {
            return Err(super::ClientError::Decode {
                service: SERVICE,
                message: "not a Jellyfin server".into(),
            });
        }
        Ok(s(&v, "Version"))
    }

    /// The route family this session settled on.
    pub fn routes(&self) -> Routes {
        match self.routes.load(Ordering::Relaxed) {
            1 => Routes::Modern,
            2 => Routes::Legacy,
            _ => Routes::Unknown,
        }
    }

    /// Runs `call` with the modern routes, falling back to the legacy ones on a 404 while the
    /// family is unknown, and remembers which worked.
    async fn dual<T, F, Fut>(&self, call: F) -> Result<T>
    where
        F: Fn(Routes) -> Fut,
        Fut: std::future::Future<Output = Result<T>>,
    {
        let known = self.routes();
        let first = if known == Routes::Legacy {
            Routes::Legacy
        } else {
            Routes::Modern
        };
        match call(first).await {
            Ok(v) => {
                self.routes.store(first as u8, Ordering::Relaxed);
                Ok(v)
            }
            Err(e) if known == Routes::Unknown && e.status() == Some(404) => {
                let r = call(Routes::Legacy).await;
                if r.is_ok() {
                    self.routes.store(Routes::Legacy as u8, Ordering::Relaxed);
                }
                r
            }
            Err(e) => Err(e),
        }
    }

    /// `/Items?userId=` or `/Users/{id}/Items`.
    fn items_req(&self, routes: Routes) -> reqwest::RequestBuilder {
        match routes {
            Routes::Legacy => self.get(&format!("/Users/{}/Items", self.user_id)),
            _ => self
                .get("/Items")
                .query(&[("userId", self.user_id.as_str())]),
        }
    }

    /// Direct-play URL (no credentials in it; send [`Jellyfin::auth_header`] with it).
    pub fn stream_url(&self, item_id: &str) -> String {
        format!("{}/Videos/{item_id}/stream?static=true", self.base)
    }

    /// Subtitle stream URL (no credentials in it; send [`Jellyfin::auth_header`] with it).
    pub fn subtitle_url(&self, item_id: &str, index: i64, format: &str) -> String {
        format!(
            "{}/Videos/{item_id}/{item_id}/Subtitles/{index}/0/Stream.{format}",
            self.base
        )
    }

    /// Triggers a metadata refresh on `item_id` so newly downloaded external subtitles are indexed.
    pub async fn refresh_item(&self, item_id: &str) -> Result<()> {
        send_ok(
            SERVICE,
            self.post(&format!("/Items/{item_id}/Refresh")).query(&[
                ("MetadataRefreshMode", "Default"),
                ("ImageRefreshMode", "Default"),
                ("ReplaceAllMetadata", "false"),
                ("ReplaceAllImages", "false"),
            ]),
        )
        .await
    }

    /// Text subtitle streams from `GET /Items/{item_id}/PlaybackInfo`.
    pub async fn text_subtitles(&self, item_id: &str) -> Result<Vec<JellyfinSubtitleStream>> {
        let v: Value = send_json(
            SERVICE,
            self.get(&format!("/Items/{item_id}/PlaybackInfo")),
        )
        .await?;
        let streams = v
            .get("MediaSources")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(|src| src.get("MediaStreams"))
            .and_then(Value::as_array);
        let Some(streams) = streams else {
            return Ok(Vec::new());
        };
        Ok(streams
            .iter()
            .filter(|st| {
                st.get("Type").and_then(Value::as_str) == Some("Subtitle")
                    && st
                        .get("IsTextSubtitleStream")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
            })
            .filter_map(|st| {
                let index = st.get("Index").and_then(Value::as_i64)?;
                let lang = s(st, "Language");
                let title = st
                    .get("DisplayTitle")
                    .or_else(|| st.get("Title"))
                    .and_then(Value::as_str)
                    .unwrap_or(if lang.is_empty() { "Subtitle" } else { &lang })
                    .to_string();
                Some(JellyfinSubtitleStream {
                    index,
                    lang,
                    title,
                    codec: s(st, "Codec"),
                    is_external: st
                        .get("IsExternal")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                })
            })
            .collect())
    }

    /// Image URL (`Primary`, `Backdrop`, `Logo`, `Thumb`), sized server-side.
    pub fn image_url(&self, item_id: &str, kind: &str, tag: &str, max_height: u32) -> String {
        if tag.is_empty() {
            return String::new();
        }
        format!(
            "{}/Items/{item_id}/Images/{kind}?tag={tag}&maxHeight={max_height}&quality=90",
            self.base
        )
    }

    /// The user's libraries (`/UserViews`): id, name and collection type (`movies`,
    /// `tvshows`, …).
    pub async fn views(&self) -> Result<Vec<JellyfinView>> {
        let v: Value = self
            .dual(|r| {
                let req = match r {
                    Routes::Legacy => self.get(&format!("/Users/{}/Views", self.user_id)),
                    _ => self
                        .get("/UserViews")
                        .query(&[("userId", self.user_id.as_str())]),
                };
                send_json(SERVICE, req)
            })
            .await?;
        Ok(items_of(&v)
            .iter()
            .map(|it| JellyfinView {
                id: s_id(it),
                name: s(it, "Name"),
                collection_type: s(it, "CollectionType"),
            })
            .filter(|v| !v.id.is_empty())
            .collect())
    }

    /// All movies (`"Movie"`) or series (`"Series"`) with user data.
    pub async fn items(&self, item_type: &str) -> Result<Vec<JellyfinItemRow>> {
        self.items_in(item_type, None).await
    }

    /// [`Jellyfin::items`] of one library (`parent` = a [`JellyfinView`] id), or all.
    pub async fn items_in(
        &self,
        item_type: &str,
        parent: Option<&str>,
    ) -> Result<Vec<JellyfinItemRow>> {
        let v: Value = self
            .dual(|r| {
                let mut req = self.items_req(r).query(&[
                    ("IncludeItemTypes", item_type),
                    ("Recursive", "true"),
                    ("Fields", ITEM_FIELDS),
                    ("EnableUserData", "true"),
                    ("ImageTypeLimit", "1"),
                    ("EnableImageTypes", "Primary,Backdrop,Logo,Thumb"),
                ]);
                if let Some(p) = parent {
                    req = req.query(&[("ParentId", p)]);
                }
                send_json(SERVICE, req)
            })
            .await?;
        Ok(items_of(&v)
            .iter()
            .filter_map(|it| self.item_row(it))
            .collect())
    }

    /// Every episode in the library (one request).
    pub async fn all_episodes(&self) -> Result<Vec<JellyfinEpisodeRow>> {
        self.all_episodes_in(None).await
    }

    /// [`Jellyfin::all_episodes`] of one library, or all.
    pub async fn all_episodes_in(&self, parent: Option<&str>) -> Result<Vec<JellyfinEpisodeRow>> {
        let v: Value = self
            .dual(|r| {
                let mut req = self.items_req(r).query(&[
                    ("IncludeItemTypes", "Episode"),
                    ("Recursive", "true"),
                    ("Fields", EPISODE_FIELDS),
                    ("EnableUserData", "true"),
                    ("EnableImageTypes", "Primary,Thumb"),
                ]);
                if let Some(p) = parent {
                    req = req.query(&[("ParentId", p)]);
                }
                send_json(SERVICE, req)
            })
            .await?;
        Ok(items_of(&v)
            .iter()
            .filter_map(|e| self.episode_row(e))
            .collect())
    }

    /// Seasons of a series: `(season id, season number)`.
    pub async fn seasons(&self, series_id: &str) -> Result<Vec<(String, i32)>> {
        let v: Value = send_json(
            SERVICE,
            self.get(&format!("/Shows/{series_id}/Seasons"))
                .query(&[("userId", self.user_id.as_str())]),
        )
        .await?;
        Ok(items_of(&v)
            .iter()
            .map(|s| (s_id(s), i(s, "IndexNumber") as i32))
            .collect())
    }

    /// Episodes of a series (one season when `season_id` is given).
    pub async fn episodes(
        &self,
        series_id: &str,
        season_id: Option<&str>,
    ) -> Result<Vec<JellyfinEpisodeRow>> {
        let mut q = vec![
            ("userId", self.user_id.as_str()),
            ("Fields", EPISODE_FIELDS),
        ];
        if let Some(sid) = season_id {
            q.push(("SeasonId", sid));
        }
        let v: Value = send_json(
            SERVICE,
            self.get(&format!("/Shows/{series_id}/Episodes")).query(&q),
        )
        .await?;
        Ok(items_of(&v)
            .iter()
            .filter_map(|e| self.episode_row(e))
            .collect())
    }

    /// Next Up episodes, one per show in progress.
    pub async fn next_up(&self, limit: u32) -> Result<Vec<JellyfinEpisodeRow>> {
        self.next_up_in(limit, None).await
    }

    /// [`Jellyfin::next_up`] within one library, or all.
    pub async fn next_up_in(
        &self,
        limit: u32,
        parent: Option<&str>,
    ) -> Result<Vec<JellyfinEpisodeRow>> {
        let limit = limit.to_string();
        let mut req = self.get("/Shows/NextUp").query(&[
            ("userId", self.user_id.as_str()),
            ("Limit", limit.as_str()),
            ("Fields", EPISODE_FIELDS),
            ("EnableUserData", "true"),
        ]);
        if let Some(p) = parent {
            req = req.query(&[("ParentId", p)]);
        }
        let v: Value = send_json(SERVICE, req).await?;
        Ok(items_of(&v)
            .iter()
            .filter_map(|e| self.episode_row(e))
            .collect())
    }

    /// Items with a resume point: movies and episodes.
    pub async fn resume(&self) -> Result<(Vec<JellyfinItemRow>, Vec<JellyfinEpisodeRow>)> {
        self.resume_in(None).await
    }

    /// [`Jellyfin::resume`] within one library, or all.
    pub async fn resume_in(
        &self,
        parent: Option<&str>,
    ) -> Result<(Vec<JellyfinItemRow>, Vec<JellyfinEpisodeRow>)> {
        let v: Value = self
            .dual(|r| {
                let mut req = match r {
                    Routes::Legacy => self.get(&format!("/Users/{}/Items/Resume", self.user_id)),
                    _ => self
                        .get("/UserItems/Resume")
                        .query(&[("userId", self.user_id.as_str())]),
                };
                if let Some(p) = parent {
                    req = req.query(&[("ParentId", p)]);
                }
                send_json(
                    SERVICE,
                    req.query(&[
                        ("MediaTypes", "Video"),
                        ("Fields", ITEM_FIELDS),
                        ("EnableUserData", "true"),
                    ]),
                )
            })
            .await?;
        let mut movies = Vec::new();
        let mut eps = Vec::new();
        for it in items_of(&v) {
            match it.get("Type").and_then(|t| t.as_str()) {
                Some("Episode") => eps.extend(self.episode_row(it)),
                Some("Movie") => movies.extend(self.item_row(it)),
                _ => {}
            }
        }
        Ok((movies, eps))
    }

    /// Mark played / unplayed on the server.
    pub async fn set_played(&self, item_id: &str, played: bool) -> Result<()> {
        self.dual(|r| {
            let path = match r {
                Routes::Legacy => {
                    format!("{}/Users/{}/PlayedItems/{item_id}", self.base, self.user_id)
                }
                _ => format!("{}/UserPlayedItems/{item_id}", self.base),
            };
            let mut req = if played {
                self.http.post(path)
            } else {
                self.http.delete(path)
            };
            if r != Routes::Legacy {
                req = req.query(&[("userId", self.user_id.as_str())]);
            }
            send_ok(SERVICE, req.header("Authorization", self.auth_header()))
        })
        .await
    }

    fn report_body(r: &PlaybackReport) -> Value {
        json!({
            "ItemId": r.item_id,
            "PositionTicks": (r.position_secs * TICKS as f64) as i64,
            "IsPaused": r.paused,
            "PlaySessionId": r.play_session_id,
            "PlayMethod": "DirectPlay",
            "CanSeek": true,
        })
    }

    /// `POST /Sessions/Playing`.
    pub async fn report_start(&self, r: &PlaybackReport) -> Result<()> {
        send_ok(
            SERVICE,
            self.post("/Sessions/Playing")
                .json(&Jellyfin::report_body(r)),
        )
        .await
    }

    /// `POST /Sessions/Playing/Progress` (call every ~10 s and on pause/seek).
    pub async fn report_progress(&self, r: &PlaybackReport) -> Result<()> {
        let mut b = Jellyfin::report_body(r);
        b["EventName"] = json!("timeupdate");
        send_ok(SERVICE, self.post("/Sessions/Playing/Progress").json(&b)).await
    }

    /// `POST /Sessions/Playing/Stopped`: Jellyfin stores the resume point (or marks played
    /// past its threshold).
    pub async fn report_stopped(&self, r: &PlaybackReport) -> Result<()> {
        send_ok(
            SERVICE,
            self.post("/Sessions/Playing/Stopped")
                .json(&Jellyfin::report_body(r)),
        )
        .await
    }

    /// Converts a `Movie` / `Series` item.
    pub fn item_row(&self, it: &Value) -> Option<JellyfinItemRow> {
        let id = s_id(it);
        let kind = match it.get("Type").and_then(|t| t.as_str())? {
            "Movie" => "movie",
            "Series" => "show",
            _ => return None,
        };
        if id.is_empty() {
            return None;
        }
        let ud = it.get("UserData").cloned().unwrap_or(Value::Null);
        let tags = it.get("ImageTags").cloned().unwrap_or(Value::Null);
        let pids = it.get("ProviderIds").cloned().unwrap_or(Value::Null);
        let backdrop_tag = it
            .get("BackdropImageTags")
            .and_then(|b| b.as_array())
            .and_then(|a| a.first())
            .and_then(|t| t.as_str())
            .unwrap_or("");
        let genres: Vec<String> = it
            .get("Genres")
            .and_then(|g| g.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|g| g.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let people: Vec<Value> = it
            .get("People")
            .and_then(|p| p.as_array())
            .map(|a| {
                a.iter()
                    .filter(|p| matches!(p.get("Type").and_then(|t| t.as_str()), Some("Actor" | "Director" | "Creator")))
                    .take(30)
                    .map(|p| {
                        let role = match p.get("Type").and_then(|t| t.as_str()) {
                            Some("Director") => "Director".to_string(),
                            Some("Creator") => "Created by".to_string(),
                            _ => s(p, "Role"),
                        };
                        let pid = s(p, "Id");
                        json!({"name": s(p, "Name"), "role": role,
                               "image": self.image_url(&pid, "Primary", &s(p, "PrimaryImageTag"), 300)})
                    })
                    .collect()
            })
            .unwrap_or_default();
        let title = s(it, "Name");
        let year = i(it, "ProductionYear");
        Some(JellyfinItemRow {
            sort_name: opt(s(it, "SortName")).unwrap_or_else(|| title.clone()),
            kind: kind.into(),
            year: (year > 0).then_some(year as i32),
            imdb: opt(s(&pids, "Imdb")),
            tmdb: opt(s(&pids, "Tmdb")),
            tvdb: opt(s(&pids, "Tvdb")),
            overview: s(it, "Overview"),
            genres: genres.join(", "),
            runtime_secs: i(it, "RunTimeTicks") / TICKS,
            played: ud.get("Played").and_then(|p| p.as_bool()).unwrap_or(false),
            position_secs: i(&ud, "PlaybackPositionTicks") / TICKS,
            last_played: parse_iso8601(&s(&ud, "LastPlayedDate")).unwrap_or(0),
            date_added: parse_iso8601(&s(it, "DateCreated")).unwrap_or(0),
            unplayed: i(&ud, "UnplayedItemCount"),
            season_count: i(it, "ChildCount"),
            rating: it.get("CommunityRating").and_then(|r| r.as_f64()),
            poster: self.image_url(&id, "Primary", &s(&tags, "Primary"), 432),
            backdrop: self.image_url(&id, "Backdrop", backdrop_tag, 1080),
            logo: self.image_url(&id, "Logo", &s(&tags, "Logo"), 300),
            fileinfo: fileinfo_jellyfin(&media_streams(it)),
            people: serde_json::to_string(&people).unwrap_or_else(|_| "[]".into()),
            id,
            title,
        })
    }

    /// Converts an `Episode` item.
    pub fn episode_row(&self, e: &Value) -> Option<JellyfinEpisodeRow> {
        let id = s_id(e);
        let series_id = s(e, "SeriesId");
        if id.is_empty() || series_id.is_empty() {
            return None;
        }
        let ud = e.get("UserData").cloned().unwrap_or(Value::Null);
        let tags = e.get("ImageTags").cloned().unwrap_or(Value::Null);
        let thumb = if !s(&tags, "Primary").is_empty() {
            self.image_url(&id, "Primary", &s(&tags, "Primary"), 360)
        } else if !s(e, "ParentThumbImageTag").is_empty() {
            self.image_url(
                &s(e, "ParentThumbItemId"),
                "Thumb",
                &s(e, "ParentThumbImageTag"),
                360,
            )
        } else {
            let bd = e
                .get("ParentBackdropImageTags")
                .and_then(|b| b.as_array())
                .and_then(|a| a.first())
                .and_then(|t| t.as_str())
                .unwrap_or("");
            self.image_url(&s(e, "ParentBackdropItemId"), "Backdrop", bd, 360)
        };
        Some(JellyfinEpisodeRow {
            series_name: s(e, "SeriesName"),
            season: i(e, "ParentIndexNumber") as i32,
            episode: i(e, "IndexNumber") as i32,
            title: s(e, "Name"),
            overview: s(e, "Overview"),
            runtime_secs: i(e, "RunTimeTicks") / TICKS,
            played: ud.get("Played").and_then(|p| p.as_bool()).unwrap_or(false),
            position_secs: i(&ud, "PlaybackPositionTicks") / TICKS,
            last_played: parse_iso8601(&s(&ud, "LastPlayedDate")).unwrap_or(0),
            thumb,
            fileinfo: fileinfo_jellyfin(&media_streams(e)),
            id,
            series_id,
        })
    }
}

fn s_id(v: &Value) -> String {
    s(v, "Id")
}

fn items_of(v: &Value) -> &[Value] {
    v.get("Items")
        .and_then(|i| i.as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn media_streams(it: &Value) -> Vec<Value> {
    if let Some(a) = it.get("MediaStreams").and_then(|m| m.as_array()) {
        return a.clone();
    }
    it.get("MediaSources")
        .and_then(|m| m.as_array())
        .and_then(|a| a.first())
        .and_then(|s| s.get("MediaStreams"))
        .and_then(|m| m.as_array())
        .cloned()
        .unwrap_or_default()
}

/// `url` itself, then (when it names no port) the same host on Jellyfin's default 8096.
pub fn candidate_bases(url: &str) -> Vec<String> {
    let url = url.trim_end_matches('/').to_string();
    let mut out = vec![url.clone()];
    if let Some(rest) = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
    {
        let (host, path) = rest
            .split_once('/')
            .map(|(h, p)| (h, format!("/{p}")))
            .unwrap_or((rest, String::new()));
        let has_port = host
            .rsplit_once(':')
            .is_some_and(|(_, p)| p.chars().all(|c| c.is_ascii_digit()) && !host.ends_with(']'));
        if !has_port {
            out.push(format!("http://{host}:8096{path}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_bases_add_default_port() {
        assert_eq!(
            candidate_bases("http://10.0.0.5/"),
            vec!["http://10.0.0.5", "http://10.0.0.5:8096"]
        );
        assert_eq!(candidate_bases("http://h:8096"), vec!["http://h:8096"]);
        assert_eq!(
            candidate_bases("https://media.example/jf"),
            vec!["https://media.example/jf", "http://media.example:8096/jf"]
        );
    }
}
