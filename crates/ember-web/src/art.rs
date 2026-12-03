//! Bounded token registry for art / picon serving and safe on-demand disk caching.
//!
//! Clients only ever receive `/api/art/{token}` URLs whose tokens were registered by this
//! server from `Store` or sample paths. Arbitrary paths and unapproved URLs are rejected
//! with 404, preventing path traversal and SSRF.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};

/// Maximum tokens retained in memory before oldest entries are evicted.
pub const MAX_TOKENS: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArtTarget {
    Local(PathBuf),
    Remote(String),
}

pub struct ArtRegistry {
    map: HashMap<String, ArtTarget>,
    order: VecDeque<String>,
    cap: usize,
}

impl Default for ArtRegistry {
    fn default() -> Self {
        Self::new(MAX_TOKENS)
    }
}

impl ArtRegistry {
    pub fn new(cap: usize) -> Self {
        Self {
            map: HashMap::with_capacity(cap.min(1024)),
            order: VecDeque::with_capacity(cap.min(1024)),
            cap: cap.max(1),
        }
    }

    /// Registers a local path or `http(s)` URL and returns `/api/art/{token}`, or `""` when empty.
    pub fn register(&mut self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        let target = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            ArtTarget::Remote(trimmed.to_string())
        } else {
            ArtTarget::Local(PathBuf::from(trimmed))
        };
        let token = ember_data::art::stem(trimmed);
        if !self.map.contains_key(&token) {
            if self.map.len() >= self.cap {
                if let Some(old) = self.order.pop_front() {
                    self.map.remove(&old);
                }
            }
            self.order.push_back(token.clone());
            self.map.insert(token.clone(), target);
        }
        format!("/api/art/{token}")
    }

    /// Looks up a previously registered token. Rejects malformed tokens immediately.
    pub fn get(&self, token: &str) -> Option<ArtTarget> {
        if !is_valid_token(token) {
            return None;
        }
        self.map.get(token).cloned()
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

pub fn is_valid_token(token: &str) -> bool {
    token.len() == 16 && token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn content_type_for_path(path: &Path, bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        return "image/png";
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg";
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    if bytes.starts_with(b"GIF8") {
        return "image/gif";
    }
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// Serves a local image file with `Content-Type` and 24h `Cache-Control`.
pub async fn serve_local_image(path: &Path) -> Response {
    match tokio::fs::read(path).await {
        Ok(bytes) => {
            let ct = content_type_for_path(path, &bytes);
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, ct)
                .header(header::CACHE_CONTROL, "public, max-age=86400")
                .body(Body::from(bytes))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Resolves and serves an art token from local disk, sync cache, or on-demand download into `ui_art_dir`.
pub async fn serve_art(
    target: ArtTarget,
    http: &reqwest::Client,
    sync_art_dir: &Path,
    ui_art_dir: &Path,
    secrets: &[String],
) -> Response {
    match target {
        ArtTarget::Local(path) => serve_local_image(&path).await,
        ArtTarget::Remote(url) => {
            if let Some(p) = ember_data::art::find(sync_art_dir, &url) {
                return serve_local_image(&p).await;
            }
            if let Some(p) = ember_data::art::find(ui_art_dir, &url) {
                return serve_local_image(&p).await;
            }
            match ember_data::art::fetch(http, &url, ui_art_dir).await {
                Ok(p) => serve_local_image(&p).await,
                Err(e) => {
                    let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
                    let msg = ember_data::mask::scrub(&e, &refs);
                    eprintln!("ember-web: art fetch failed: {msg}");
                    StatusCode::BAD_GATEWAY.into_response()
                }
            }
        }
    }
}

/// Default UI art cache directory (`$XDG_CACHE_HOME/ember/ui-art` or `~/.cache/ember/ui-art`).
pub fn default_ui_art_dir() -> PathBuf {
    let base = match std::env::var_os("XDG_CACHE_HOME") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/root"))
            .join(".cache"),
    };
    base.join("ember/ui-art")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_bounds_and_validates_tokens() {
        let mut reg = ArtRegistry::new(3);
        assert_eq!(reg.register(""), "");
        let u1 = reg.register("/tmp/a.jpg");
        let u2 = reg.register("https://example.com/b.png");
        let _u3 = reg.register("/tmp/c.webp");
        assert_eq!(reg.len(), 3);
        let t1 = u1.strip_prefix("/api/art/").unwrap();
        let t2 = u2.strip_prefix("/api/art/").unwrap();
        assert!(reg.get(t1).is_some());
        assert!(reg.get(t2).is_some());

        // Evicts oldest (t1) when capacity exceeded.
        let u4 = reg.register("/tmp/d.jpg");
        assert_eq!(reg.len(), 3);
        assert!(reg.get(t1).is_none());
        let t4 = u4.strip_prefix("/api/art/").unwrap();
        assert!(reg.get(t4).is_some());

        // Rejects unknown / traversal / invalid tokens.
        assert!(reg.get("../../etc/passwd").is_none());
        assert!(reg.get("0000000000000000").is_none());
        assert!(reg.get("not-hex-16-chars").is_none());
    }
}
