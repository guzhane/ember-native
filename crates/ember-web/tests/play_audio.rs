//! `audio=<csv>` on `/api/play` and `/stream/jf/{id}/hls`: the client names the audio codecs
//! it can play, the fallback URL carries them, and the Jellyfin HLS request asks for them
//! (checked against a recording mock Jellyfin upstream).

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::http::{StatusCode, Uri};
use axum::Router;
use ember_data::clients::jellyfin::Jellyfin;
use ember_data::config::{Config, JellyfinConfig};
use ember_data::store::write::{JellyfinItemRow, TrexCatalogue, TrexMovieRow};
use ember_data::store::{now, Store};
use ember_web::router;
use ember_web::state::{AppState, StateOptions};
use reqwest::Client;
use serde_json::Value;

type Seen = Arc<Mutex<Vec<String>>>;

/// Mock Jellyfin: records the query string of every `master.m3u8` request.
async fn spawn_upstream(seen: Seen) -> String {
    let router =
        Router::new().route(
            "/Videos/{id}/master.m3u8",
            axum::routing::get(move |uri: Uri| {
                let seen = seen.clone();
                async move {
                    seen.lock()
                        .unwrap()
                        .push(uri.query().unwrap_or("").to_string());
                    (
                    [(axum::http::header::CONTENT_TYPE, "application/vnd.apple.mpegurl")],
                    "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=3000000\nmain.m3u8?MediaSourceId=jfm1\n",
                )
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

/// A store with one Jellyfin movie (`jfm1`) and one Trex movie (`501`).
fn store(dir: &std::path::Path) -> Store {
    let mut store = Store::open(&dir.join("ember.db")).unwrap();
    let t = now();
    let items = vec![JellyfinItemRow {
        id: "jfm1".into(),
        kind: "movie".into(),
        title: "JF Movie".into(),
        sort_name: "JF Movie".into(),
        year: Some(2020),
        runtime_secs: 7200,
        date_added: t,
        ..Default::default()
    }];
    store.replace_jellyfin_library(&items, &[]).unwrap();
    store
        .replace_trex_catalogue(&TrexCatalogue {
            categories: vec![(
                "movie".into(),
                "10".into(),
                "Action".into(),
                "EN | Action".into(),
            )],
            movies: vec![TrexMovieRow {
                stream_id: 501,
                title: "The Matrix".into(),
                norm: "the matrix".into(),
                mkey: "the matrix".into(),
                year: Some(1999),
                added: t,
                ext: "mkv".into(),
                name: "The Matrix (1999)".into(),
                categories: vec!["10".into()],
                ..Default::default()
            }],
            series: Vec::new(),
        })
        .unwrap();
    store
}

/// Spawns ember-web wired to the recording mock Jellyfin. Returns (ember base URL, seen).
async fn app(tmp: &tempfile::TempDir) -> (String, Seen) {
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let up = spawn_upstream(seen.clone()).await;
    let cfg = Config {
        jellyfin: JellyfinConfig {
            url: up.clone(),
            token: "TEST_TOKEN".into(),
            user_id: "u1".into(),
            libraries: Vec::new(),
        },
        ..Default::default()
    };
    let jf = Jellyfin::new(ember_data::clients::http_client(), &cfg.jellyfin);
    let state = AppState::new(
        store(tmp.path()),
        cfg,
        jf,
        None,
        None,
        StateOptions {
            no_report: true,
            sync_art_dir: Some(tmp.path().join("sync-art")),
            ui_art_dir: Some(tmp.path().join("ui-art")),
            ..Default::default()
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let app = router(state);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), seen)
}

async fn get_json(c: &Client, url: String) -> (StatusCode, Value) {
    let r = c.get(url).send().await.unwrap();
    let st = r.status();
    (st, r.json().await.unwrap_or(Value::Null))
}

/// Fetches the HLS master through ember and returns the AudioCodec value jf_hls sent upstream.
async fn hls_audio_codec(c: &Client, base: &str, seen: &Seen, fallback: &str) -> String {
    seen.lock().unwrap().clear();
    let r = c.get(format!("{base}{fallback}")).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::OK, "{fallback}");
    let queries = seen.lock().unwrap().clone();
    assert_eq!(queries.len(), 1, "one upstream master request: {queries:?}");
    queries[0]
        .split('&')
        .find_map(|kv| kv.strip_prefix("AudioCodec="))
        .unwrap_or_else(|| panic!("no AudioCodec in {}", queries[0]))
        .to_string()
}

#[tokio::test]
async fn audio_param_drives_fallback_and_jf_hls_codecs() {
    let tmp = tempfile::tempdir().unwrap();
    let (base, seen) = app(&tmp).await;
    let c = Client::new();

    // Absent: fallback unchanged, upstream keeps today's list.
    let (st, p) = get_json(&c, format!("{base}/api/play/jf/movie/jfm1")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p["url"], "/stream/jf/jfm1");
    assert_eq!(p["fallback_url"], "/stream/jf/jfm1/hls");
    assert_eq!(
        hls_audio_codec(&c, &base, &seen, "/stream/jf/jfm1/hls").await,
        "aac,ac3,eac3"
    );

    // audio=aac,ac3
    let (_, p) = get_json(&c, format!("{base}/api/play/jf/movie/jfm1?audio=aac,ac3")).await;
    assert_eq!(p["url"], "/stream/jf/jfm1");
    assert_eq!(p["fallback_url"], "/stream/jf/jfm1/hls?audio=aac,ac3");
    assert_eq!(
        hls_audio_codec(&c, &base, &seen, "/stream/jf/jfm1/hls?audio=aac,ac3").await,
        "aac,ac3"
    );

    // audio=dts,truehd: valid tokens, but Jellyfin HLS cannot output them → aac.
    let (_, p) = get_json(
        &c,
        format!("{base}/api/play/jf/movie/jfm1?audio=dts,truehd"),
    )
    .await;
    assert_eq!(p["fallback_url"], "/stream/jf/jfm1/hls?audio=dts,truehd");
    assert_eq!(
        hls_audio_codec(&c, &base, &seen, "/stream/jf/jfm1/hls?audio=dts,truehd").await,
        "aac"
    );

    // Junk tokens are dropped, the rest normalised.
    let (_, p) = get_json(
        &c,
        format!("{base}/api/play/jf/movie/jfm1?audio=aac,../x,EAC3"),
    )
    .await;
    assert_eq!(p["fallback_url"], "/stream/jf/jfm1/hls?audio=aac,eac3");
    assert_eq!(
        hls_audio_codec(&c, &base, &seen, "/stream/jf/jfm1/hls?audio=aac,eac3").await,
        "aac,eac3"
    );

    // Nothing valid → exactly today's fallback.
    let (_, p) = get_json(&c, format!("{base}/api/play/jf/movie/jfm1?audio=../x")).await;
    assert_eq!(p["fallback_url"], "/stream/jf/jfm1/hls");

    // Profile still works alongside audio, in either order.
    let (st, p) = get_json(
        &c,
        format!("{base}/api/play/jf/movie/jfm1?profile=1&audio=aac"),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p["fallback_url"], "/stream/jf/jfm1/hls?audio=aac");
    let (st, p) = get_json(
        &c,
        format!("{base}/api/play/jf/movie/jfm1?audio=aac&profile=1"),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p["fallback_url"], "/stream/jf/jfm1/hls?audio=aac");
    let (st, v) = get_json(
        &c,
        format!("{base}/api/play/jf/movie/jfm1?profile=99&audio=aac"),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(v["error"], "unknown_profile");

    // Trex items ignore the audio parameter and always offer the stereo AAC fallback.
    let (st, p) = get_json(&c, format!("{base}/api/play/trex/movie/501?audio=aac,ac3")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p["url"], "/stream/trex/movie/501");
    assert_eq!(p["fallback_url"], "/stream/trex/movie/501/aac", "{p}");
}
