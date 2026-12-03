//! Safe static file serving for `--web-dir` (with SPA `index.html` fallback) and
//! `/assets/fonts/*`, `/assets/icons/*`.

use std::path::{Component, Path, PathBuf};

use axum::body::Body;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};

/// Resolves a relative URL path safely inside `root`, rejecting any traversal (`..`, `\`, NUL).
pub fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    if rel.contains('\\') || rel.contains('\0') {
        return None;
    }
    let rel = rel.trim_start_matches('/');
    let mut out = root.to_path_buf();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

pub fn mime_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        Some("vtt") => "text/vtt; charset=utf-8",
        _ => "application/octet-stream",
    }
}

pub async fn serve_file(path: &Path, cache_control: &'static str) -> Option<Response> {
    let meta = tokio::fs::metadata(path).await.ok()?;
    if !meta.is_file() {
        return None;
    }
    let bytes = tokio::fs::read(path).await.ok()?;
    let mime = mime_for_path(path);
    Some(
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .header(header::CACHE_CONTROL, cache_control)
            .body(Body::from(bytes))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
    )
}

/// Serves a file from `web_dir` or falls back to `web_dir/index.html` for SPA routes.
pub async fn serve_web_dir(web_dir: &Path, req_path: &str) -> Response {
    let rel = req_path.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    if let Some(candidate) = safe_join(web_dir, rel) {
        let cc = if rel.ends_with(".html") {
            "no-cache"
        } else {
            "public, max-age=3600"
        };
        if let Some(resp) = serve_file(&candidate, cc).await {
            return resp;
        }
    } else {
        return StatusCode::BAD_REQUEST.into_response();
    }
    // SPA fallback for extensionless routes.
    let has_ext = Path::new(rel).extension().is_some();
    if !has_ext {
        let index = web_dir.join("index.html");
        if let Some(resp) = serve_file(&index, "no-cache").await {
            return resp;
        }
    }
    StatusCode::NOT_FOUND.into_response()
}

/// Serves `/assets/fonts/*` or `/assets/icons/*` safely from `assets_dir`.
pub async fn serve_asset(assets_dir: &Path, subdir: &str, rel: &str) -> Response {
    let sub = assets_dir.join(subdir);
    let Some(candidate) = safe_join(&sub, rel) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match serve_file(&candidate, "public, max-age=86400").await {
        Some(resp) => resp,
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_join_blocks_traversal() {
        let root = Path::new("/srv/web");
        assert_eq!(safe_join(root, "app.js"), Some(PathBuf::from("/srv/web/app.js")));
        assert_eq!(
            safe_join(root, "/css/main.css"),
            Some(PathBuf::from("/srv/web/css/main.css"))
        );
        assert!(safe_join(root, "../etc/passwd").is_none());
        assert!(safe_join(root, "a/../../etc/passwd").is_none());
        assert!(safe_join(root, "foo\\bar").is_none());
    }
}
