//! Trakt: public lists with the app key (weekly most-watched, trending, related, search) and
//! the owner's account (history, watched set) through a device-login token.
//!
//! Trakt rotates refresh tokens: a refresh invalidates the old refresh token. So:
//! - refreshes are single-flight (an async mutex held across the request, plus an advisory
//!   file lock next to the token so a second process on this machine waits and re-reads);
//! - the new token is written atomically (temp file, mode 0600, rename) *before* it is used,
//!   and the previous one is kept as `trakt_token.json.bak` until the new one has worked once
//!   (an authed request succeeded); if the new one is rejected, the backup is restored so the
//!   next refresh can try the previous refresh token;
//! - only network errors and 5xx are retried, never a 4xx;
//! - a network error or 5xx is never an auth failure: the token file is left alone, and while
//!   the current access token has not expired it keeps being used;
//! - the token file must never be copied to a second machine: whichever refreshes first locks
//!   the other out. Log in on each machine separately.

use super::{net_err, send_json, ClientError, Result};
use crate::config::TraktConfig;
use crate::model::Kind;
use crate::text::parse_iso8601;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SERVICE: &str = "trakt";
const OOB: &str = "urn:ietf:wg:oauth:2.0:oob";
/// Refresh when the token has less than this left (sync runs daily).
pub const REFRESH_EARLY: i64 = 2 * 86400;

/// Stored device token (Trakt's `/oauth/token` response plus `expires_at`).
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TraktToken {
    pub access_token: String,
    pub refresh_token: String,
    #[serde(default)]
    pub expires_in: i64,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub expires_at: i64,
}

/// Trakt ids of a title.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct TraktIds {
    #[serde(default)]
    pub trakt: Option<i64>,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub imdb: Option<String>,
    #[serde(default)]
    pub tmdb: Option<i64>,
    #[serde(default)]
    pub tvdb: Option<i64>,
}

impl TraktIds {
    /// `imdb:…`, `tmdb:…`, `trakt:…` keys for watched-set membership.
    pub fn keys(&self) -> HashSet<String> {
        let mut k = HashSet::new();
        if let Some(i) = self.imdb.as_deref().filter(|i| !i.is_empty()) {
            k.insert(format!("imdb:{i}"));
        }
        if let Some(t) = self.tmdb {
            k.insert(format!("tmdb:{t}"));
        }
        if let Some(t) = self.trakt {
            k.insert(format!("trakt:{t}"));
        }
        k
    }
}

/// A movie or show as Trakt lists it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct TraktTitle {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub ids: TraktIds,
}

/// One entry of the owner's history (episodes are reported as their show).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    pub kind: Kind,
    pub title: TraktTitle,
    pub watched_at: i64,
}

/// Device-login code to show the owner.
#[derive(Clone, Deserialize, PartialEq, Eq)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    #[serde(default)]
    pub expires_in: i64,
    #[serde(default)]
    pub interval: i64,
}

/// Trakt client.
pub struct Trakt {
    http: reqwest::Client,
    base: String,
    client_id: String,
    client_secret: String,
    token_path: PathBuf,
    token: tokio::sync::Mutex<Option<TraktToken>>,
}

fn plural(kind: Kind) -> &'static str {
    if kind == Kind::Movie {
        "movies"
    } else {
        "shows"
    }
}

fn single(kind: Kind) -> &'static str {
    if kind == Kind::Movie {
        "movie"
    } else {
        "show"
    }
}

// Manual `Debug`: tokens and device codes must never reach a log through `{:?}`.
impl std::fmt::Debug for TraktToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TraktToken")
            .field("access_token", &"<set>")
            .field("refresh_token", &"<set>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl std::fmt::Debug for DeviceCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceCode")
            .field("device_code", &"<set>")
            .field("user_code", &self.user_code)
            .field("verification_url", &self.verification_url)
            .finish()
    }
}

/// The previous token, kept next to `path` until a rotated one has worked once.
pub fn backup_path(path: &Path) -> PathBuf {
    path.with_extension("json.bak")
}

/// The token file, or its backup when the file is missing or unreadable.
fn load_or_backup(path: &Path) -> Option<TraktToken> {
    load_token(path).or_else(|| load_token(&backup_path(path)))
}

/// Reads a token file; `None` unless it has both tokens.
pub fn load_token(path: &Path) -> Option<TraktToken> {
    let t: TraktToken = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (!t.access_token.is_empty() && !t.refresh_token.is_empty()).then_some(t)
}

/// Writes a token atomically with mode 0600 (temp file, fsync, rename).
pub fn save_token(path: &Path, t: &mut TraktToken) -> std::io::Result<()> {
    use std::io::Write;
    let created = if t.created_at > 0 {
        t.created_at
    } else {
        crate::store::now()
    };
    t.expires_at = created + t.expires_in;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(match path.extension().and_then(|e| e.to_str()) {
        Some("bak") => "bak.tmp",
        _ => "json.tmp",
    });
    // `mode` applies only when the file is created: a leftover temp file could keep wider
    // permissions, so start from a fresh one.
    let _ = std::fs::remove_file(&tmp);
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut f = opts.open(&tmp)?;
        f.write_all(&serde_json::to_vec(t).map_err(std::io::Error::other)?)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

impl Trakt {
    /// `None` without a client id. Uses `cfg.api_url` when set, else `https://api.trakt.tv`.
    pub fn new(http: reqwest::Client, cfg: &TraktConfig, token_path: PathBuf) -> Option<Trakt> {
        let base = if cfg.api_url.is_empty() {
            "https://api.trakt.tv"
        } else {
            cfg.api_url.as_str()
        };
        Trakt::with_base(http, cfg, token_path, base)
    }

    pub fn with_base(
        http: reqwest::Client,
        cfg: &TraktConfig,
        token_path: PathBuf,
        base: &str,
    ) -> Option<Trakt> {
        if cfg.client_id.is_empty() {
            return None;
        }
        Some(Trakt {
            http,
            base: base.trim_end_matches('/').to_string(),
            client_id: cfg.client_id.clone(),
            client_secret: cfg.client_secret.clone(),
            token: tokio::sync::Mutex::new(load_or_backup(&token_path)),
            token_path,
        })
    }

    /// True when a device token is on disk.
    pub async fn authed(&self) -> bool {
        self.token.lock().await.is_some() || load_or_backup(&self.token_path).is_some()
    }

    fn with_client(&self, mut body: Value) -> Value {
        body["client_id"] = json!(self.client_id);
        if !self.client_secret.is_empty() {
            body["client_secret"] = json!(self.client_secret);
        }
        body
    }

    async fn post_auth(&self, path: &str, body: &Value) -> Result<reqwest::Response> {
        self.http
            .post(format!("{}{path}", self.base))
            .header("Content-Type", "application/json")
            .json(body)
            .send()
            .await
            .map_err(|e| net_err(SERVICE, e))
    }

    /// Refreshes the token when it is close to expiry. `Ok(false)` without a token;
    /// [`ClientError::Auth`] only when Trakt refuses the refresh (400/401/403: the owner must
    /// log in again). A network error, 429 or 5xx is returned as such and leaves the token
    /// file untouched; while the current access token is still valid it is simply kept
    /// (`Ok(true)`) and the refresh is tried again next time.
    pub async fn ensure_fresh(&self) -> Result<bool> {
        let mut guard = self.token.lock().await;
        // Another process may have rotated the token: the file is the source of truth.
        *guard = load_or_backup(&self.token_path).or(guard.take());
        let Some(tok) = guard.clone() else {
            return Ok(false);
        };
        if tok.expires_at - crate::store::now() > REFRESH_EARLY {
            return Ok(true);
        }
        let lock_path = self.token_path.with_extension("lock");
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(|e| ClientError::Auth(format!("trakt: token lock: {e}")))?;
        lock.lock()
            .map_err(|e| ClientError::Auth(format!("trakt: token lock: {e}")))?;
        // Re-read under the lock: a concurrent refresh may already have rotated it.
        let tok = load_or_backup(&self.token_path).unwrap_or(tok);
        if tok.expires_at - crate::store::now() > REFRESH_EARLY {
            *guard = Some(tok);
            return Ok(true);
        }
        let body = self.with_client(json!({
            "refresh_token": tok.refresh_token, "redirect_uri": OOB, "grant_type": "refresh_token"
        }));
        let mut last = None;
        for attempt in 0..2 {
            match self.post_auth("/oauth/token", &body).await {
                Ok(resp) if resp.status().is_success() => {
                    // Trakt has rotated the refresh token by now. If the body is lost the new
                    // one is gone and only a new device login helps (said so in the log).
                    let mut new: TraktToken = match resp.json().await {
                        Ok(t) => t,
                        Err(e) => {
                            let message = e.without_url().to_string();
                            eprintln!(
                                "ember: trakt: refresh accepted but its answer was lost ({message}); \
                                 if the next refresh is refused, log in again"
                            );
                            return Err(ClientError::Decode {
                                service: SERVICE,
                                message,
                            });
                        }
                    };
                    // Keep the previous token until the new one has worked once, then persist
                    // the new one before anything can use (or lose) it.
                    if let Err(e) = save_token(&backup_path(&self.token_path), &mut tok.clone()) {
                        eprintln!("ember: trakt: token backup not saved: {e}");
                    }
                    save_token(&self.token_path, &mut new)
                        .map_err(|e| ClientError::Auth(format!("trakt: token not saved: {e}")))?;
                    *guard = Some(new);
                    return Ok(true);
                }
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    if matches!(status, 400 | 401 | 403) {
                        return Err(ClientError::Auth(format!(
                            "trakt token refresh refused (HTTP {status}); log in again"
                        )));
                    }
                    last = Some(ClientError::Status {
                        service: SERVICE,
                        status,
                    });
                    if status < 500 || attempt == 1 {
                        break;
                    }
                }
                Err(e) => {
                    last = Some(e);
                    if attempt == 1 {
                        break;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let e = last.unwrap_or(ClientError::Network {
            service: SERVICE,
            message: "refresh failed".into(),
        });
        if tok.expires_at > crate::store::now() {
            eprintln!(
                "ember: trakt: token refresh failed ({e}); using the current token meanwhile"
            );
            *guard = Some(tok);
            return Ok(true);
        }
        Err(e)
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str, auth: bool) -> Result<T> {
        let mut req = self
            .http
            .get(format!("{}{path}", self.base))
            .header("trakt-api-version", "2")
            .header("trakt-api-key", &self.client_id)
            .header("Content-Type", "application/json");
        if !auth {
            return send_json(SERVICE, req).await;
        }
        if !self.ensure_fresh().await? {
            return Err(ClientError::Auth("trakt: not logged in".into()));
        }
        let token = self
            .token
            .lock()
            .await
            .as_ref()
            .map(|t| t.access_token.clone())
            .unwrap_or_default();
        req = req.bearer_auth(token);
        let resp = req.send().await.map_err(|e| net_err(SERVICE, e))?;
        let status = resp.status().as_u16();
        let bak = backup_path(&self.token_path);
        if (200..300).contains(&status) {
            // The rotated token works: the previous one is no longer needed.
            if bak.exists() {
                let _ = std::fs::remove_file(&bak);
            }
        } else if status == 401 && bak.exists() {
            // A rotated token Trakt does not accept: go back to the previous one, so the next
            // refresh tries its refresh token instead of a dead pair.
            let mut guard = self.token.lock().await;
            if std::fs::rename(&bak, &self.token_path).is_ok() {
                eprintln!("ember: trakt: new token rejected; restored the previous one");
            }
            *guard = load_token(&self.token_path);
        }
        if !(200..300).contains(&status) {
            return Err(ClientError::Status {
                service: SERVICE,
                status,
            });
        }
        let bytes = resp.bytes().await.map_err(|e| net_err(SERVICE, e))?;
        serde_json::from_slice(&bytes).map_err(|e| ClientError::Decode {
            service: SERVICE,
            message: e.to_string(),
        })
    }

    fn ranked(rows: Vec<Value>, kind: Kind) -> Vec<TraktTitle> {
        rows.into_iter()
            .filter_map(|r| serde_json::from_value::<TraktTitle>(r.get(single(kind))?.clone()).ok())
            .collect()
    }

    /// Weekly most-watched (Spotlight and Trending source).
    pub async fn weekly(&self, kind: Kind, limit: u32) -> Result<Vec<TraktTitle>> {
        let rows: Vec<Value> = self
            .get(
                &format!("/{}/watched/weekly?limit={limit}", plural(kind)),
                false,
            )
            .await?;
        Ok(Trakt::ranked(rows, kind))
    }

    /// Trending right now.
    pub async fn trending(&self, kind: Kind, limit: u32) -> Result<Vec<TraktTitle>> {
        let rows: Vec<Value> = self
            .get(&format!("/{}/trending?limit={limit}", plural(kind)), false)
            .await?;
        Ok(Trakt::ranked(rows, kind))
    }

    /// Related titles (`id`: Trakt id, slug or IMDb id).
    pub async fn related(&self, kind: Kind, id: &str, limit: u32) -> Result<Vec<TraktTitle>> {
        self.get(
            &format!("/{}/{id}/related?limit={limit}", plural(kind)),
            false,
        )
        .await
    }

    /// Looks a title up by TMDb id.
    pub async fn by_tmdb(&self, kind: Kind, tmdb: &str) -> Result<Option<TraktTitle>> {
        let rows: Vec<Value> = self
            .get(&format!("/search/tmdb/{tmdb}?type={}", single(kind)), false)
            .await?;
        Ok(Trakt::ranked(rows, kind).into_iter().next())
    }

    /// Cast and crew with headshots (`id`: Trakt id, slug or IMDb id, never a bare TMDb
    /// number: Trakt would read that as its own id). Raw payload; see [`crate::people::trim`].
    pub async fn people(&self, kind: Kind, id: &str) -> Result<Value> {
        self.get(
            &format!("/{}/{id}/people?extended=images", plural(kind)),
            false,
        )
        .await
    }

    /// A title with `?extended=images` (logo, fanart, …).
    pub async fn title_images(&self, kind: Kind, id: &str) -> Result<Value> {
        self.get(&format!("/{}/{id}?extended=images", plural(kind)), false)
            .await
    }

    /// Clearlogo URL from `?extended=images`, if Trakt has one.
    pub async fn logo(&self, kind: Kind, id: &str) -> Result<Option<String>> {
        let u = crate::people::logo_url(&self.title_images(kind, id).await?);
        Ok((!u.is_empty()).then_some(u))
    }

    /// The owner's latest watches, newest first.
    pub async fn history(&self, limit: u32) -> Result<Vec<HistoryEntry>> {
        let rows: Vec<Value> = self
            .get(&format!("/sync/history?limit={limit}"), true)
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let (kind, key) = if r.get("type").and_then(|t| t.as_str()) == Some("movie") {
                    (Kind::Movie, "movie")
                } else {
                    (Kind::Show, "show")
                };
                let title = serde_json::from_value::<TraktTitle>(r.get(key)?.clone()).ok()?;
                let watched_at = r
                    .get("watched_at")
                    .and_then(|w| w.as_str())
                    .and_then(parse_iso8601)
                    .unwrap_or(0);
                Some(HistoryEntry {
                    kind,
                    title,
                    watched_at,
                })
            })
            .collect())
    }

    /// Id keys of everything the owner has watched (`kind` Movie or Show).
    pub async fn watched(&self, kind: Kind) -> Result<HashSet<String>> {
        let rows: Vec<Value> = self
            .get(
                &format!("/sync/watched/{}?extended=noseasons", plural(kind)),
                true,
            )
            .await?;
        let mut out = HashSet::new();
        for r in Trakt::ranked(rows, kind) {
            out.extend(r.ids.keys());
        }
        Ok(out)
    }

    /// Starts a device login: show `user_code` and `verification_url` to the owner.
    pub async fn device_code(&self) -> Result<DeviceCode> {
        send_json(
            SERVICE,
            self.http
                .post(format!("{}/oauth/device/code", self.base))
                .header("Content-Type", "application/json")
                .json(&json!({"client_id": self.client_id})),
        )
        .await
    }

    /// Polls a device login once: `Ok(true)` when the token was issued and saved, `Ok(false)`
    /// while the owner has not entered the code yet (or polling too fast).
    pub async fn poll_device_token(&self, device_code: &str) -> Result<bool> {
        let resp = self
            .post_auth(
                "/oauth/device/token",
                &self.with_client(json!({"code": device_code})),
            )
            .await?;
        match resp.status().as_u16() {
            200 => {
                let mut t: TraktToken = resp.json().await.map_err(|e| ClientError::Decode {
                    service: SERVICE,
                    message: e.without_url().to_string(),
                })?;
                save_token(&self.token_path, &mut t)
                    .map_err(|e| ClientError::Auth(format!("trakt: token not saved: {e}")))?;
                *self.token.lock().await = Some(t);
                Ok(true)
            }
            400 | 429 => Ok(false),
            404 => Err(ClientError::Auth("trakt: invalid device code".into())),
            409 => Err(ClientError::Auth("trakt: code already used".into())),
            410 => Err(ClientError::Auth("trakt: code expired".into())),
            418 => Err(ClientError::Auth("trakt: denied on trakt.tv".into())),
            s => Err(ClientError::Status {
                service: SERVICE,
                status: s,
            }),
        }
    }
}
