//! Streaming media proxy for Jellyfin, Trex VOD, and Live TV.
//!
//! Credentials (Jellyfin auth headers, Xtream host/username/password) stay strictly
//! server-side: client URLs are opaque `/stream/...` routes, HLS `.m3u8` manifests
//! are rewritten so every nested playlist and segment flows through this proxy, and
//! media bytes are streamed chunk-by-chunk without buffering in RAM.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use ember_data::clients::xtream::StreamKind;
use ember_data::model::{ItemRef, Kind, ProfileId};
use serde::Deserialize;

use crate::state::AppState;

/// Maximum manifest size accepted when rewriting `.m3u8` playlists.
const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;

#[derive(Deserialize)]
pub struct HlsSegQuery {
    pub p: String,
}

/// Audio codecs a client may name in `audio=` (anything else is dropped).
const AUDIO_CODEC_WHITELIST: &[&str] =
    &["aac", "ac3", "eac3", "mp3", "opus", "flac", "dts", "truehd"];

/// The subset of audio codecs Jellyfin's HLS transcoder can output.
const JF_HLS_AUDIO: &[&str] = &["aac", "ac3", "eac3", "mp3", "opus"];

/// The `audio` parameter of a request URI, parsed separately so it coexists with other
/// query parameters (`profile`). Absent or unparsable → `None`.
#[derive(Deserialize)]
struct AudioParam {
    #[serde(default)]
    audio: Option<String>,
}

fn audio_raw(uri: &Uri) -> Option<String> {
    Query::<AudioParam>::try_from_uri(uri).ok()?.0.audio
}

/// Normalises a client's `audio=` csv: split on ',', trim, lowercase, keep only whitelisted
/// tokens, dedupe, keep order. Output tokens are static whitelist strings, never raw input.
pub fn normalise_audio_codecs(raw: &str) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for tok in raw.split(',') {
        let tok = tok.trim().to_ascii_lowercase();
        if let Some(&codec) = AUDIO_CODEC_WHITELIST.iter().find(|&&c| c == tok) {
            if !out.contains(&codec) {
                out.push(codec);
            }
        }
    }
    out
}

/// The valid `audio=` codecs a play request names, or `None` when the parameter is absent
/// or no valid codec remains (then the fallback is exactly what it was before).
pub fn play_audio_codecs(uri: &Uri) -> Option<Vec<&'static str>> {
    let codecs = normalise_audio_codecs(&audio_raw(uri)?);
    (!codecs.is_empty()).then_some(codecs)
}

/// The Jellyfin `AudioCodec` value for `jf_hls`: today's list when `audio` is absent, else the
/// requested codecs that Jellyfin HLS can output (order kept), or `aac` if none are left.
pub fn jf_hls_audio_codec(uri: &Uri) -> String {
    let Some(raw) = audio_raw(uri) else {
        return "aac,ac3,eac3".into();
    };
    let codecs: Vec<&str> = normalise_audio_codecs(&raw)
        .into_iter()
        .filter(|c| JF_HLS_AUDIO.contains(c))
        .collect();
    if codecs.is_empty() {
        "aac".into()
    } else {
        codecs.join(",")
    }
}

fn is_safe_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Validates a relative HLS path under Jellyfin's `/Videos/{id}/` prefix.
pub fn validate_jf_hls_rel(p: &str) -> Option<&str> {
    let p = p.trim();
    if p.is_empty()
        || p.len() > 2048
        || p.starts_with('/')
        || p.contains("://")
        || p.contains('\\')
        || p.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return None;
    }
    let path_part = p.split(['?', '#']).next().unwrap_or("");
    if path_part.is_empty() {
        return None;
    }
    for seg in path_part.split('/') {
        if seg == ".." || seg == "." {
            return None;
        }
    }
    Some(p)
}

fn copy_stream_headers(src: &reqwest::header::HeaderMap, dst: &mut axum::http::response::Builder) {
    for name in [
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
    ] {
        if let Some(val) = src.get(name.as_str()) {
            if let Ok(hv) = HeaderValue::from_bytes(val.as_bytes()) {
                *dst = std::mem::replace(dst, Response::builder()).header(name, hv);
            }
        }
    }
}

fn stream_reqwest_response(resp: reqwest::Response) -> Response {
    let status =
        StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut builder = Response::builder().status(status);
    copy_stream_headers(resp.headers(), &mut builder);
    let body = Body::from_stream(resp.bytes_stream());
    builder
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn read_bounded_text(mut resp: reqwest::Response) -> Result<String, StatusCode> {
    if resp
        .content_length()
        .is_some_and(|n| n > MAX_MANIFEST_BYTES as u64)
    {
        return Err(StatusCode::BAD_GATEWAY);
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|_| StatusCode::BAD_GATEWAY)? {
        if buf.len() + chunk.len() > MAX_MANIFEST_BYTES {
            return Err(StatusCode::BAD_GATEWAY);
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn is_m3u8_response(url_path: &str, headers: &reqwest::header::HeaderMap) -> bool {
    let ct = headers
        .get(header::CONTENT_TYPE.as_str())
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ct.contains("mpegurl") {
        return true;
    }
    let clean = url_path.split(['?', '#']).next().unwrap_or("");
    clean.to_ascii_lowercase().ends_with(".m3u8")
}

/// Strips sensitive query params (`api_key`, `token`, etc.) from a Jellyfin relative URI.
fn strip_secret_query_params(uri: &str) -> String {
    let Some((path, query)) = uri.split_once('?') else {
        return uri.to_string();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            let k = pair.split('=').next().unwrap_or("").to_ascii_lowercase();
            !matches!(
                k.as_str(),
                "api_key" | "apikey" | "token" | "access_token" | "password" | "username"
            )
        })
        .collect();
    if kept.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{}", kept.join("&"))
    }
}

/// Resolves a URI in a Jellyfin HLS manifest into a relative path under `/Videos/{id}/`,
/// returning `/stream/jf/{id}/hls-seg?p=...`.
pub fn rewrite_jf_uri(
    id: &str,
    jf_base: &str,
    current_dir: &str,
    raw_uri: &str,
) -> Option<String> {
    let raw = raw_uri.trim();
    if raw.is_empty() {
        return None;
    }
    let videos_prefix = format!("/Videos/{id}/");
    let full_prefix = format!("{}/Videos/{id}/", jf_base.trim_end_matches('/'));
    let rel = if let Some(rest) = raw.strip_prefix(&full_prefix) {
        rest.to_string()
    } else if let Some(rest) = raw.strip_prefix(&videos_prefix) {
        rest.to_string()
    } else if raw.starts_with("http://") || raw.starts_with("https://") || raw.starts_with('/') {
        return None;
    } else if current_dir.is_empty() {
        raw.to_string()
    } else {
        format!("{current_dir}/{raw}")
    };
    let cleaned = strip_secret_query_params(&rel);
    let valid = validate_jf_hls_rel(&cleaned)?;
    Some(format!(
        "/stream/jf/{id}/hls-seg?p={}",
        ember_data::mask::percent_encode(valid)
    ))
}

/// Rewrites every URI line and `URI="..."` attribute in an `.m3u8` manifest using `map_uri`.
pub fn rewrite_m3u8<F>(manifest: &str, mut map_uri: F) -> String
where
    F: FnMut(&str) -> Option<String>,
{
    let mut out = String::with_capacity(manifest.len() + 256);
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            out.push('\n');
            continue;
        }
        if trimmed.starts_with('#') {
            out.push_str(&rewrite_tag_uris(line, &mut map_uri));
            out.push('\n');
        } else {
            match map_uri(trimmed) {
                Some(rewritten) => out.push_str(&rewritten),
                None => out.push_str(trimmed),
            }
            out.push('\n');
        }
    }
    out
}

fn rewrite_tag_uris<F>(line: &str, map_uri: &mut F) -> String
where
    F: FnMut(&str) -> Option<String>,
{
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(idx) = rest.find("URI=\"") {
        out.push_str(&rest[..idx + 5]);
        let after = &rest[idx + 5..];
        if let Some(end) = after.find('"') {
            let uri = &after[..end];
            match map_uri(uri) {
                Some(rewritten) => out.push_str(&rewritten),
                None => out.push_str(uri),
            }
            out.push('"');
            rest = &after[end + 1..];
        } else {
            out.push_str(after);
            return out;
        }
    }
    out.push_str(rest);
    out
}

/// Rewrites a live `.m3u8` manifest, resolving each URI against `upstream_base` and
/// replacing it with an opaque `/stream/live-seg/{token}` URL so Xtream credentials
/// and provider hosts never appear in the manifest sent to the TV.
pub fn rewrite_live_m3u8(
    manifest: &str,
    upstream_base: &reqwest::Url,
    state: &AppState,
) -> String {
    let mut segs = state.live_segs.lock().unwrap_or_else(|e| e.into_inner());
    rewrite_m3u8(manifest, |uri| {
        let resolved = upstream_base.join(uri).ok()?;
        let token = segs.register(resolved.into());
        Some(format!("/stream/live-seg/{token}"))
    })
}

/// `GET /stream/jf/{id}` — direct-play proxy with `Authorization` header and `Range` forwarding.
pub async fn jf_direct(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !is_safe_id(&id) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(jf) = &state.jellyfin else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let url = jf.stream_url(&id);
    let mut req = state
        .stream_http
        .get(&url)
        .header("Authorization", jf.auth_header());
    if let Some(range) = headers.get(header::RANGE) {
        req = req.header("Range", range.as_bytes());
    }
    match req.send().await {
        Ok(resp) => stream_reqwest_response(resp),
        Err(e) => {
            eprintln!(
                "ember-web: jf direct stream failed: {}",
                state.scrub(&e.without_url().to_string())
            );
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}

/// `GET /stream/jf/{id}/hls` — proxies Jellyfin HLS master playlist with rewritten segment URLs.
pub async fn jf_hls(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    uri: Uri,
) -> Response {
    if !is_safe_id(&id) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(jf) = &state.jellyfin else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    // `audio` is built only from whitelisted static codec names, never from raw input.
    let audio = jf_hls_audio_codec(&uri);
    let url = format!(
        "{}/Videos/{id}/master.m3u8?MediaSourceId={id}&VideoCodec=h264,hevc&AudioCodec={audio}&MaxAudioChannels=6&TranscodingMaxAudioChannels=6&SegmentContainer=ts",
        jf.base()
    );
    let resp = match state
        .stream_http
        .get(&url)
        .header("Authorization", jf.auth_header())
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!(
                "ember-web: jf hls failed: {}",
                state.scrub(&e.without_url().to_string())
            );
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    if !resp.status().is_success() {
        return StatusCode::from_u16(resp.status().as_u16())
            .unwrap_or(StatusCode::BAD_GATEWAY)
            .into_response();
    }
    let text = match read_bounded_text(resp).await {
        Ok(t) => t,
        Err(st) => return st.into_response(),
    };
    let rewritten = rewrite_m3u8(&text, |uri| rewrite_jf_uri(&id, jf.base(), "", uri));
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(rewritten))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// `GET /stream/jf/{id}/hls-seg?p=...` — proxies validated relative Jellyfin HLS sub-playlists & segments.
pub async fn jf_hls_seg(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<HlsSegQuery>,
    headers: HeaderMap,
) -> Response {
    if !is_safe_id(&id) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(rel) = validate_jf_hls_rel(&q.p) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(jf) = &state.jellyfin else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let url = format!("{}/Videos/{id}/{rel}", jf.base());
    let mut req = state
        .stream_http
        .get(&url)
        .header("Authorization", jf.auth_header());
    if let Some(range) = headers.get(header::RANGE) {
        req = req.header("Range", range.as_bytes());
    }
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            eprintln!(
                "ember-web: jf hls seg failed: {}",
                state.scrub(&e.without_url().to_string())
            );
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    if resp.status().is_success() && is_m3u8_response(rel, resp.headers()) {
        let dir = rel
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .rsplit_once('/')
            .map(|(d, _)| d)
            .unwrap_or("");
        let text = match read_bounded_text(resp).await {
            Ok(t) => t,
            Err(st) => return st.into_response(),
        };
        let rewritten = rewrite_m3u8(&text, |uri| rewrite_jf_uri(&id, jf.base(), dir, uri));
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")
            .header(header::CACHE_CONTROL, "no-store")
            .body(Body::from(rewritten))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }
    stream_reqwest_response(resp)
}

/// `GET /stream/jf/{id}/sub/{index}` — proxies a Jellyfin WebVTT subtitle track.
pub async fn jf_subtitle(
    State(state): State<Arc<AppState>>,
    Path((id, index)): Path<(String, i64)>,
) -> Response {
    if !is_safe_id(&id) || index < 0 {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(jf) = &state.jellyfin else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let url = format!("{}/Videos/{id}/{id}/Subtitles/{index}/0/Stream.vtt", jf.base());
    match state
        .api_http
        .get(&url)
        .header("Authorization", jf.auth_header())
        .send()
        .await
    {
        Ok(resp) => stream_reqwest_response(resp),
        Err(e) => {
            eprintln!(
                "ember-web: jf subtitle failed: {}",
                state.scrub(&e.without_url().to_string())
            );
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}

fn resolve_trex_vod_url(state: &AppState, kind_str: &str, id: &str) -> Result<String, StatusCode> {
    let kind = Kind::parse(kind_str).ok_or(StatusCode::BAD_REQUEST)?;
    let xtream = state.xtream.as_ref().ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let target = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        state.refresh_indices_if_changed(&store);
        store.play_target(ProfileId::DEFAULT, &ItemRef::trex(kind, id))
    };
    let target = match target {
        Ok(Some(t)) => t,
        Ok(None) => return Err(StatusCode::NOT_FOUND),
        Err(e) => {
            eprintln!("ember-web: trex play_target error: {e}");
            return Err(StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    Ok(xtream.vod_url(target.item.kind, &target.item.id, &target.ext))
}

/// `GET /stream/trex/{kind}/{id}` — proxies Trex VOD stream with `Range` forwarding.
pub async fn trex_stream(
    State(state): State<Arc<AppState>>,
    Path((kind_str, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let url = match resolve_trex_vod_url(&state, &kind_str, &id) {
        Ok(u) => u,
        Err(st) => return st.into_response(),
    };
    let mut req = state.stream_http.get(&url);
    if let Some(range) = headers.get(header::RANGE) {
        req = req.header("Range", range.as_bytes());
    }
    match req.send().await {
        Ok(resp) => stream_reqwest_response(resp),
        Err(e) => {
            eprintln!(
                "ember-web: trex stream failed: {}",
                state.scrub(&e.without_url().to_string())
            );
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}

/// `GET /stream/trex/{kind}/{id}/aac` — fallback stream that copies video untouched and
/// transcodes audio to stereo AAC in fragmented MP4 for clients that cannot decode AC-3/DTS.
pub async fn trex_stream_aac(
    State(state): State<Arc<AppState>>,
    Path((kind_str, id)): Path<(String, String)>,
) -> Response {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;

    let url = match resolve_trex_vod_url(&state, &kind_str, &id) {
        Ok(u) => u,
        Err(st) => return st.into_response(),
    };

    let mut cmd = tokio::process::Command::new("ffmpeg");
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-reconnect",
            "1",
            "-reconnect_streamed",
            "1",
            "-reconnect_delay_max",
            "5",
            "-analyzeduration",
            "2000000",
            "-probesize",
            "2000000",
            "-i",
            &url,
            "-map",
            "0:v:0",
            "-map",
            "0:a:0?",
            "-sn",
            "-c:v",
            "copy",
            "-c:a",
            "aac",
            "-ac",
            "2",
            "-b:a",
            "192k",
            "-movflags",
            "frag_keyframe+empty_moov+default_base_moof",
            "-f",
            "mp4",
            "pipe:1",
        ]);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ember-web: trex aac fallback failed to spawn ffmpeg: {e}");
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    let Some(stdout) = child.stdout.take() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };

    let stream = futures_util::stream::unfold((child, stdout), |(child, mut stdout)| async move {
        let mut buf = vec![0u8; 64 * 1024];
        match stdout.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok::<Vec<u8>, std::io::Error>(buf), (child, stdout)))
            }
            Err(e) => Some((Err(e), (child, stdout))),
        }
    });

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "video/mp4")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// `GET /stream/live/{id_with_ext}` — proxies Xtream live `.m3u8` (credential-rewritten) or `.ts`.
pub async fn live_stream(
    State(state): State<Arc<AppState>>,
    Path(id_with_ext): Path<String>,
) -> Response {
    let (stream_id, is_hls) = if let Some(id) = id_with_ext.strip_suffix(".m3u8") {
        (id, true)
    } else if let Some(id) = id_with_ext.strip_suffix(".ts") {
        (id, false)
    } else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if stream_id.is_empty() || !stream_id.bytes().all(|b| b.is_ascii_digit()) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(xtream) = &state.xtream else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let ext = if is_hls { "m3u8" } else { "ts" };
    let url = xtream.stream_url(StreamKind::Live, stream_id, ext);
    let resp = match state.stream_http.get(&url).send().await {
        Ok(r) => r,
        Err(e) => {
            eprintln!(
                "ember-web: live stream failed: {}",
                state.scrub(&e.without_url().to_string())
            );
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    if !is_hls {
        return stream_reqwest_response(resp);
    }
    if !resp.status().is_success() {
        return StatusCode::from_u16(resp.status().as_u16())
            .unwrap_or(StatusCode::BAD_GATEWAY)
            .into_response();
    }
    let final_url = resp.url().clone();
    let text = match read_bounded_text(resp).await {
        Ok(t) => t,
        Err(st) => return st.into_response(),
    };
    let rewritten = rewrite_live_m3u8(&text, &final_url, &state);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(rewritten))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// `GET /stream/live-seg/{token}` — proxies an opaque live HLS segment / nested playlist token.
pub async fn live_seg(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> Response {
    let upstream = {
        let segs = state.live_segs.lock().unwrap_or_else(|e| e.into_inner());
        segs.get(&token)
    };
    let Some(url) = upstream else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut req = state.stream_http.get(&url);
    if let Some(range) = headers.get(header::RANGE) {
        req = req.header("Range", range.as_bytes());
    }
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            eprintln!(
                "ember-web: live seg failed: {}",
                state.scrub(&e.without_url().to_string())
            );
            return StatusCode::BAD_GATEWAY.into_response();
        }
    };
    if resp.status().is_success() && is_m3u8_response(resp.url().path(), resp.headers()) {
        let final_url = resp.url().clone();
        let text = match read_bounded_text(resp).await {
            Ok(t) => t,
            Err(st) => return st.into_response(),
        };
        let rewritten = rewrite_live_m3u8(&text, &final_url, &state);
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")
            .header(header::CACHE_CONTROL, "no-store")
            .body(Body::from(rewritten))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
    }
    stream_reqwest_response(resp)
}

/// `GET /stream/sub/{token}` — proxies an external `.srt` subtitle as WebVTT.
pub async fn external_subtitle(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> Response {
    let upstream = {
        let subs = state.external_subs.lock().unwrap_or_else(|e| e.into_inner());
        subs.get(&token)
    };
    let Some(url) = upstream else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let req = state
        .api_http
        .get(&url)
        .timeout(std::time::Duration::from_secs(15));
    let resp = match tokio::time::timeout(std::time::Duration::from_secs(15), req.send()).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            eprintln!(
                "ember-web: external subtitle failed: {}",
                state.scrub(&e.without_url().to_string())
            );
            return StatusCode::BAD_GATEWAY.into_response();
        }
        Err(_) => return StatusCode::GATEWAY_TIMEOUT.into_response(),
    };
    if !resp.status().is_success() {
        return StatusCode::from_u16(resp.status().as_u16())
            .unwrap_or(StatusCode::BAD_GATEWAY)
            .into_response();
    }
    let text = match read_bounded_text(resp).await {
        Ok(t) => t,
        Err(st) => return st.into_response(),
    };
    let vtt = ember_data::clients::opensubtitles::srt_to_vtt(&text);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/vtt; charset=utf-8")
        .header(header::CACHE_CONTROL, "public, max-age=3600")
        .body(Body::from(vtt))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// `GET /stream/sub-synced/{token}` — serves a server-synced WebVTT subtitle from cache.
pub async fn synced_subtitle(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> Response {
    let vtt = {
        let cache = state.synced_subs.lock().unwrap_or_else(|e| e.into_inner());
        cache.get(&token)
    };
    let Some(vtt) = vtt else {
        return StatusCode::NOT_FOUND.into_response();
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/vtt; charset=utf-8")
        .header(header::CACHE_CONTROL, "public, max-age=3600")
        .body(Body::from(vtt))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Fetches a WebVTT subtitle payload from one of Ember's own internal `/stream/...` routes.
/// Rejects arbitrary URLs to prevent SSRF.
pub async fn fetch_internal_subtitle_vtt(
    state: &AppState,
    sub_url: &str,
) -> Result<String, (StatusCode, &'static str)> {
    let path = sub_url.trim().split(['?', '#']).next().unwrap_or("");

    if let Some(token) = path.strip_prefix("/stream/sub-synced/") {
        let vtt = {
            let cache = state.synced_subs.lock().unwrap_or_else(|e| e.into_inner());
            cache.get(token)
        };
        return vtt.ok_or((StatusCode::NOT_FOUND, "subtitle not found"));
    }

    if let Some(token) = path.strip_prefix("/stream/sub/") {
        let upstream = {
            let subs = state.external_subs.lock().unwrap_or_else(|e| e.into_inner());
            subs.get(token)
        };
        let Some(url) = upstream else {
            return Err((StatusCode::NOT_FOUND, "subtitle not found"));
        };
        let req = state
            .api_http
            .get(&url)
            .timeout(std::time::Duration::from_secs(15));
        let resp = tokio::time::timeout(std::time::Duration::from_secs(15), req.send())
            .await
            .map_err(|_| (StatusCode::GATEWAY_TIMEOUT, "subtitle download timed out"))?
            .map_err(|_| (StatusCode::BAD_GATEWAY, "subtitle download failed"))?;
        if !resp.status().is_success() {
            return Err((StatusCode::BAD_GATEWAY, "subtitle download failed"));
        }
        let text = read_bounded_text(resp)
            .await
            .map_err(|st| (st, "subtitle payload invalid"))?;
        return Ok(ember_data::clients::opensubtitles::srt_to_vtt(&text));
    }

    if let Some(rest) = path.strip_prefix("/stream/jf/") {
        let Some((id, idx_str)) = rest.split_once("/sub/") else {
            return Err((StatusCode::BAD_REQUEST, "invalid subtitle url"));
        };
        let Ok(index) = idx_str.parse::<i64>() else {
            return Err((StatusCode::BAD_REQUEST, "invalid subtitle index"));
        };
        if !is_safe_id(id) || index < 0 {
            return Err((StatusCode::BAD_REQUEST, "invalid subtitle url"));
        }
        let Some(jf) = &state.jellyfin else {
            return Err((StatusCode::SERVICE_UNAVAILABLE, "Jellyfin is not configured"));
        };
        let url = format!("{}/Videos/{id}/{id}/Subtitles/{index}/0/Stream.vtt", jf.base());
        let resp = state
            .api_http
            .get(&url)
            .header("Authorization", jf.auth_header())
            .timeout(std::time::Duration::from_secs(15))
            .send()
            .await
            .map_err(|_| (StatusCode::BAD_GATEWAY, "Jellyfin subtitle fetch failed"))?;
        if !resp.status().is_success() {
            return Err((StatusCode::BAD_GATEWAY, "Jellyfin subtitle fetch failed"));
        }
        let text = read_bounded_text(resp)
            .await
            .map_err(|st| (st, "subtitle payload invalid"))?;
        return Ok(text);
    }

    Err((StatusCode::BAD_REQUEST, "invalid subtitle url"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jf_hls_validation_blocks_traversal_and_ssrf() {
        assert_eq!(
            validate_jf_hls_rel("hls1/main/0.ts?MediaSourceId=1"),
            Some("hls1/main/0.ts?MediaSourceId=1")
        );
        assert!(validate_jf_hls_rel("/etc/passwd").is_none());
        assert!(validate_jf_hls_rel("../secret.ts").is_none());
        assert!(validate_jf_hls_rel("a/../../secret.ts").is_none());
        assert!(validate_jf_hls_rel("http://evil.example/x.ts").is_none());
        assert!(validate_jf_hls_rel("foo\\bar.ts").is_none());
        assert!(validate_jf_hls_rel("").is_none());
    }

    #[test]
    fn jf_m3u8_rewriting_strips_api_keys_and_rewrites_tags() {
        let manifest = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",URI=\"audio.m3u8?api_key=SECRET123&MediaSourceId=abc\"
#EXT-X-STREAM-INF:BANDWIDTH=5000000
main.m3u8?MediaSourceId=abc&api_key=SECRET123
/Videos/abc/hls1/main/0.ts?token=SECRET123
";
        let out = rewrite_m3u8(manifest, |u| {
            rewrite_jf_uri("abc", "http://192.168.1.10:8096", "", u)
        });
        assert!(!out.contains("SECRET123"), "token leaked: {out}");
        assert!(out.contains("/stream/jf/abc/hls-seg?p="), "{out}");
        assert!(out.contains("URI=\"/stream/jf/abc/hls-seg?p="), "{out}");
    }

    #[test]
    fn audio_normaliser_keeps_whitelist_in_order_deduped() {
        assert_eq!(normalise_audio_codecs("aac,ac3"), vec!["aac", "ac3"]);
        assert_eq!(normalise_audio_codecs(" AAC , eac3 ,aac,"), vec!["aac", "eac3"]);
        assert_eq!(normalise_audio_codecs("aac,../x,EAC3"), vec!["aac", "eac3"]);
        assert_eq!(
            normalise_audio_codecs("dts,truehd,flac"),
            vec!["dts", "truehd", "flac"]
        );
        assert_eq!(normalise_audio_codecs("vorbis,,;drop table"), Vec::<&str>::new());
        assert_eq!(normalise_audio_codecs(""), Vec::<&str>::new());
    }

    #[test]
    fn jf_hls_audio_codec_selection() {
        let uri = |q: &str| format!("/stream/jf/x/hls{q}").parse::<Uri>().unwrap();
        assert_eq!(jf_hls_audio_codec(&uri("")), "aac,ac3,eac3");
        assert_eq!(jf_hls_audio_codec(&uri("?audio=aac,ac3")), "aac,ac3");
        assert_eq!(jf_hls_audio_codec(&uri("?audio=eac3,aac,eac3")), "eac3,aac");
        assert_eq!(jf_hls_audio_codec(&uri("?audio=dts,truehd")), "aac");
        assert_eq!(jf_hls_audio_codec(&uri("?audio=../x")), "aac");
        assert_eq!(jf_hls_audio_codec(&uri("?p=1&audio=mp3")), "mp3");
        assert_eq!(play_audio_codecs(&uri("")), None);
        assert_eq!(play_audio_codecs(&uri("?audio=bogus")), None);
        assert_eq!(
            play_audio_codecs(&uri("?audio=aac,EAC3")),
            Some(vec!["aac", "eac3"])
        );
    }
}
