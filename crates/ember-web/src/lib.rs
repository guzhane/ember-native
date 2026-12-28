//! `ember-web`: lightweight LAN JSON API + art/picon cache + streaming media proxy
//! for the LG webOS TV app, sharing `ember-data` alongside `ember.service`.

pub mod api;
pub mod art;
pub mod dto;
pub mod sample;
pub mod state;
pub mod static_files;
pub mod stream;
pub mod subsync;
pub mod system;

use std::sync::Arc;

use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;

use crate::state::AppState;

async fn cors_middleware(req: Request, next: Next) -> Response {
    let mut resp = if req.method() == Method::OPTIONS {
        StatusCode::NO_CONTENT.into_response()
    } else {
        next.run(req).await
    };
    let h = resp.headers_mut();
    h.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, DELETE, OPTIONS"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type, Range"),
    );
    resp
}

async fn asset_fonts(State(state): State<Arc<AppState>>, Path(rel): Path<String>) -> Response {
    let Some(dir) = &state.assets_dir else {
        return StatusCode::NOT_FOUND.into_response();
    };
    static_files::serve_asset(dir, "fonts", &rel).await
}

async fn asset_icons(State(state): State<Arc<AppState>>, Path(rel): Path<String>) -> Response {
    let Some(dir) = &state.assets_dir else {
        return StatusCode::NOT_FOUND.into_response();
    };
    static_files::serve_asset(dir, "icons", &rel).await
}

async fn web_fallback(State(state): State<Arc<AppState>>, uri: Uri) -> Response {
    let path = uri.path();
    if path.starts_with("/api/") || path.starts_with("/stream/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(web_dir) = &state.web_dir else {
        return StatusCode::NOT_FOUND.into_response();
    };
    static_files::serve_web_dir(web_dir, path).await
}

/// Builds the full Axum `Router` with CORS headers and `OPTIONS` preflight support.
pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        // JSON API
        .route("/api/health", get(api::health))
        .route("/api/home", get(api::home))
        .route("/api/jellyfin", get(api::jellyfin))
        .route("/api/trex/browse", get(api::trex_browse))
        .route("/api/trex/search", get(api::trex_search))
        .route("/api/info/{source}/{kind}/{id}", get(api::info))
        .route("/api/episodes/{source}/{id}/{season}", get(api::episodes))
        .route("/api/live", get(api::live))
        .route("/api/live/group/{id}", get(api::live_group))
        .route("/api/play/{source}/{kind}/{id}", get(api::play))
        .route("/api/subtitles/find/{kind}/{id}", post(api::find_subtitles))
        .route(
            "/api/subtitles/find/{source}/{kind}/{id}",
            post(api::find_subtitles_with_source),
        )
        .route(
            "/api/subtitles/sync/{source}/{kind}/{id}",
            post(api::sync_subtitle),
        )
        .route("/api/art/{token}", get(api::art))
        .route("/api/progress", post(api::progress))
        .route("/api/watched", post(api::watched))
        .route("/api/mylist", post(api::mylist))
        .route("/api/system", get(api::system_info))
        .route(
            "/api/profiles",
            get(api::profiles).post(api::create_profile),
        )
        .route(
            "/api/profiles/{id}",
            post(api::update_profile).delete(api::delete_profile),
        )
        .route("/api/profiles/{id}/pin", post(api::set_profile_pin))
        .route("/api/profiles/{id}/unlock", post(api::unlock_profile))
        // Streaming media proxy
        .route("/stream/jf/{id}", get(stream::jf_direct))
        .route("/stream/jf/{id}/hls", get(stream::jf_hls))
        .route("/stream/jf/{id}/hls-seg", get(stream::jf_hls_seg))
        .route("/stream/jf/{id}/sub/{index}", get(stream::jf_subtitle))
        .route("/stream/sub/{token}", get(stream::external_subtitle))
        .route("/stream/sub-synced/{token}", get(stream::synced_subtitle))
        .route("/stream/trex/{kind}/{id}", get(stream::trex_stream))
        .route("/stream/trex/{kind}/{id}/aac", get(stream::trex_stream_aac))
        .route("/stream/live/{id_with_ext}", get(stream::live_stream))
        .route("/stream/live-seg/{token}", get(stream::live_seg))
        // Static assets (fonts, icons)
        .route("/assets/fonts/{*path}", get(asset_fonts))
        .route("/assets/icons/{*path}", get(asset_icons))
        // Optional webOS static UI fallback
        .fallback(web_fallback)
        .layer(middleware::from_fn(cors_middleware))
        .with_state(state)
}
