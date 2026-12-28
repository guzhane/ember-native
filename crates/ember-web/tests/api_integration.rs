use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Path as AxumPath;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::Router;
use ember_data::clients::jellyfin::Jellyfin;
use ember_data::clients::xtream::Xtream;
use ember_data::config::{BazarrConfig, Config, JellyfinConfig, XtreamConfig};
use ember_data::epg::EpgRow;
use ember_data::model::{ItemRef, Kind, ProfileId};
use ember_data::store::write::{
    JellyfinEpisodeRow, JellyfinItemRow, LiveChannelRow, TrexCatalogue, TrexEpisodeRow,
    TrexMovieRow, TrexSeriesRow,
};
use ember_data::store::{now, Store};
use ember_web::router;
use ember_web::state::{AppState, StateOptions};
use serde_json::{json, Value};

async fn spawn_app(state: Arc<AppState>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let app = router(state);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

fn populated_store(art_file: &std::path::Path) -> Store {
    let mut store = Store::open_in_memory().unwrap();
    let t = now();
    store.set_meta("last_full_sync", &t.to_string()).unwrap();

    // Jellyfin items: 10 movies + 1 show + 2 episodes
    let mut jf_items = Vec::new();
    for i in 0..10 {
        jf_items.push(JellyfinItemRow {
            id: format!("jfm{i}"),
            kind: "movie".into(),
            title: format!("JF Movie {i:02}"),
            sort_name: format!("JF Movie {i:02}"),
            year: Some(2015 + i),
            overview: format!("Plot for movie {i}"),
            genres: "Drama, Thriller".into(),
            runtime_secs: 7200,
            played: i == 0, // newest is already watched -> tag should be ""
            position_secs: if i == 1 { 1800 } else { 0 },
            last_played: if i == 1 { t - 100 } else { 0 },
            date_added: t - (i as i64 * 1000),
            poster: art_file.to_string_lossy().into_owned(),
            backdrop: art_file.to_string_lossy().into_owned(),
            logo: String::new(),
            fileinfo: "4K HDR · Dolby Atmos 5.1".into(),
            people: json!([{"name": "Actor One", "role": "Hero", "image": ""}]).to_string(),
            ..Default::default()
        });
    }
    jf_items.push(JellyfinItemRow {
        id: "jfs1".into(),
        kind: "show".into(),
        title: "Widow's Bay".into(),
        sort_name: "Widow's Bay".into(),
        year: Some(2026),
        overview: "A coastal mystery.".into(),
        genres: "Drama, Mystery".into(),
        season_count: 2,
        date_added: t,
        poster: art_file.to_string_lossy().into_owned(),
        backdrop: art_file.to_string_lossy().into_owned(),
        fileinfo: "1080p · Dolby Digital 5.1".into(),
        ..Default::default()
    });
    let jf_eps = vec![
        JellyfinEpisodeRow {
            id: "jfe1".into(),
            series_id: "jfs1".into(),
            series_name: "Widow's Bay".into(),
            season: 1,
            episode: 1,
            title: "Arrival".into(),
            overview: "First episode.".into(),
            runtime_secs: 3000,
            played: true,
            position_secs: 0,
            last_played: t - 500,
            thumb: art_file.to_string_lossy().into_owned(),
            fileinfo: "1080p · AAC 5.1".into(),
        },
        JellyfinEpisodeRow {
            id: "jfe2".into(),
            series_id: "jfs1".into(),
            series_name: "Widow's Bay".into(),
            season: 1,
            episode: 2,
            title: "Low Tide".into(),
            overview: "Second episode.".into(),
            runtime_secs: 3000,
            played: false,
            position_secs: 900,
            last_played: t - 50,
            thumb: art_file.to_string_lossy().into_owned(),
            fileinfo: "1080p · AAC 5.1".into(),
        },
        JellyfinEpisodeRow {
            id: "jfe3".into(),
            series_id: "jfs1".into(),
            series_name: "Widow's Bay".into(),
            season: 2,
            episode: 1,
            title: "Return".into(),
            overview: "Season 2 opener.".into(),
            runtime_secs: 3200,
            played: false,
            position_secs: 0,
            last_played: 0,
            thumb: art_file.to_string_lossy().into_owned(),
            fileinfo: "1080p · AAC 5.1".into(),
        },
    ];
    store.replace_jellyfin_library(&jf_items, &jf_eps).unwrap();
    store
        .set_jellyfin_continue(&[("jfm1".into(), "movie".into(), t - 100)])
        .unwrap();
    // Watch state is Ember's own, per profile (the mirror's played/position are not read):
    // the same state as above, for the default profile.
    let p = ProfileId::DEFAULT;
    store
        .mark_watched(p, &ItemRef::jf(Kind::Movie, "jfm0"), true)
        .unwrap();
    store
        .record_progress(p, &ItemRef::jf(Kind::Movie, "jfm1"), 1800, 7200)
        .unwrap();
    store
        .mark_watched(p, &ItemRef::jf(Kind::Episode, "jfe1"), true)
        .unwrap();
    store
        .record_progress(p, &ItemRef::jf(Kind::Episode, "jfe2"), 900, 3000)
        .unwrap();

    // Trex catalogue
    let cat = TrexCatalogue {
        categories: vec![
            ("movie".into(), "10".into(), "Action".into(), "EN | Action".into()),
            ("movie".into(), "20".into(), "Sci-Fi".into(), "EN | Sci-Fi".into()),
            ("show".into(), "30".into(), "Drama".into(), "EN | Drama".into()),
        ],
        movies: vec![
            TrexMovieRow {
                stream_id: 501,
                title: "The Matrix".into(),
                norm: "the matrix".into(),
                mkey: "the matrix".into(),
                year: Some(1999),
                rating: Some(8.7),
                icon: art_file.to_string_lossy().into_owned(),
                added: t - 100,
                ext: "mkv".into(),
                name: "The Matrix (1999)".into(),
                pref: 0,
                categories: vec!["10".into(), "20".into()],
                ..Default::default()
            },
            TrexMovieRow {
                stream_id: 502,
                title: "Nobody 2".into(),
                norm: "nobody 2".into(),
                mkey: "nobody 2".into(),
                year: Some(2025),
                rating: Some(6.8),
                icon: art_file.to_string_lossy().into_owned(),
                added: t,
                ext: "mp4".into(),
                name: "Nobody 2 (2025)".into(),
                pref: 0,
                categories: vec!["10".into()],
                ..Default::default()
            },
            TrexMovieRow {
                stream_id: 503,
                title: "Blade Runner 2049".into(),
                norm: "blade runner 2049".into(),
                mkey: "blade runner 2049".into(),
                year: Some(2017),
                rating: Some(8.0),
                icon: art_file.to_string_lossy().into_owned(),
                added: t - 50,
                ext: "mkv".into(),
                name: "Blade Runner 2049 (2017)".into(),
                pref: 0,
                categories: vec!["20".into()],
                ..Default::default()
            },
        ],
        series: vec![TrexSeriesRow {
            series_id: 601,
            title: "Dark".into(),
            norm: "dark".into(),
            mkey: "dark".into(),
            year: Some(2017),
            genre: "Mystery, Sci-Fi".into(),
            plot: "A missing child sets four families on a frantic hunt.".into(),
            cover: art_file.to_string_lossy().into_owned(),
            backdrop: art_file.to_string_lossy().into_owned(),
            rating: Some(8.8),
            last_modified: t,
            name: "Dark".into(),
            pref: 0,
            categories: vec!["30".into()],
            ..Default::default()
        }],
    };
    store.replace_trex_catalogue(&cat).unwrap();
    store
        .put_trex_details(
            "show",
            "601",
            &json!({"plot": "Time travel mystery.", "cast": "Louis Hofmann, Lisa Vicari"}),
            Some(&[TrexEpisodeRow {
                id: "9001".into(),
                season: 1,
                episode: 1,
                title: "Secrets".into(),
                plot: "In 2019, a local boy's disappearance stokes fear.".into(),
                thumb: art_file.to_string_lossy().into_owned(),
                duration_secs: 3100,
                ext: "mkv".into(),
                fileinfo: "1080p · AAC 5.1".into(),
            }]),
        )
        .unwrap();

    // Computed home rows
    store
        .set_home_row(
            "spotlight",
            &[
                ItemRef::jf(ember_data::model::Kind::Movie, "jfm1"),
                ItemRef::trex(ember_data::model::Kind::Movie, "503"),
            ],
        )
        .unwrap();
    store
        .set_home_row(
            "trex_movie_trend",
            &[
                ItemRef::trex(ember_data::model::Kind::Movie, "502"),
                ItemRef::trex(ember_data::model::Kind::Movie, "501"),
            ],
        )
        .unwrap();
    store
        .set_home_row(
            "trex_movie_new",
            &[ItemRef::trex(ember_data::model::Kind::Movie, "502")],
        )
        .unwrap();

    // Live TV + EPG
    store
        .replace_live(
            &[("g1".into(), "News".into()), ("g2".into(), "Sports".into())],
            &[
                LiveChannelRow {
                    stream_id: 7001,
                    name: "BBC One HD".into(),
                    num: 1,
                    icon: art_file.to_string_lossy().into_owned(),
                    group_id: "g1".into(),
                    epg_id: "bbc1.uk".into(),
                },
                LiveChannelRow {
                    stream_id: 7002,
                    name: "Sky Sports F1".into(),
                    num: 2,
                    icon: art_file.to_string_lossy().into_owned(),
                    group_id: "g2".into(),
                    epg_id: "f1.uk".into(),
                },
            ],
        )
        .unwrap();
    store.set_live_favourites(&[7001, 7002]).unwrap();
    store
        .replace_epg(
            &[(
                "bbc1.uk".into(),
                vec![
                    EpgRow {
                        start: t - 1200,
                        stop: t + 2400,
                        title: "Evening News".into(),
                        description: "Top stories.".into(),
                    },
                    EpgRow {
                        start: t + 2400,
                        stop: t + 6000,
                        title: "Weather Tonight".into(),
                        description: "Forecast.".into(),
                    },
                ],
            )],
            &["bbc1.uk".into(), "f1.uk".into()],
            t,
        )
        .unwrap();

    store
}

#[tokio::test]
async fn cors_and_options_preflight() {
    let state = AppState::new(
        Store::open_in_memory().unwrap(),
        Config::default(),
        None,
        None,
        None,
        StateOptions {
            sample: true,
            ..Default::default()
        },
    );
    let base = spawn_app(state).await;
    let client = reqwest::Client::new();

    let pre = client
        .request(reqwest::Method::OPTIONS, format!("{base}/api/home"))
        .send()
        .await
        .unwrap();
    assert_eq!(pre.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        pre.headers().get("access-control-allow-origin").unwrap(),
        "*"
    );
    assert_eq!(
        pre.headers().get("access-control-allow-methods").unwrap(),
        "GET, POST, DELETE, OPTIONS"
    );
    assert_eq!(
        pre.headers().get("access-control-allow-headers").unwrap(),
        "Content-Type, Range"
    );

    let res = client.get(format!("{base}/api/health")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers().get("access-control-allow-origin").unwrap(),
        "*"
    );
    let v: Value = res.json().await.unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["sample"], true);
}

#[tokio::test]
async fn store_endpoints_home_jellyfin_trex_info_live_and_mutations() {
    let tmp = tempfile::tempdir().unwrap();
    let img_path = tmp.path().join("poster.png");
    // Minimal PNG magic header + padding
    std::fs::write(&img_path, b"\x89PNG\r\n\x1a\nfake-png-data").unwrap();

    let store = populated_store(&img_path);
    let state = AppState::new(
        store,
        Config::default(),
        None,
        None,
        None,
        StateOptions {
            sync_art_dir: Some(tmp.path().join("sync-art")),
            ui_art_dir: Some(tmp.path().join("ui-art")),
            ..Default::default()
        },
    );
    let base = spawn_app(state).await;
    let client = reqwest::Client::new();

    // 1. Health
    let v: Value = client
        .get(format!("{base}/api/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["sample"], false);
    assert!(v["last_sync"].as_i64().is_some());
    assert_eq!(v["sources"]["jellyfin"], true);
    assert_eq!(v["sources"]["trex"], true);
    assert_eq!(v["sources"]["live"], true);

    // 2. Home
    let v: Value = client
        .get(format!("{base}/api/home"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["spotlight"].as_array().unwrap().len(), 2);
    assert_eq!(v["spotlight"][0]["source"], "jf");
    assert_eq!(v["spotlight"][1]["source"], "trex");
    let backdrop_url = v["spotlight"][0]["backdrop"].as_str().unwrap().to_string();
    assert!(backdrop_url.starts_with("/api/art/"), "{backdrop_url}");

    let rows = v["rows"].as_array().unwrap();
    let trend = rows
        .iter()
        .find(|r| r["id"] == "trex_movie_trend")
        .expect("trend row");
    assert_eq!(trend["kind"], "poster");
    assert_eq!(trend["items"][0]["rank"], 1);
    assert_eq!(trend["items"][1]["rank"], 2);
    let cont = rows
        .iter()
        .find(|r| r["id"] == "continue")
        .expect("continue row");
    assert_eq!(cont["kind"], "landscape");
    assert!(cont["items"][0]["rank"].is_null());

    // 3. Art token serving + safety
    let art_res = client
        .get(format!("{base}{backdrop_url}"))
        .send()
        .await
        .unwrap();
    assert_eq!(art_res.status(), StatusCode::OK);
    assert_eq!(art_res.headers().get("content-type").unwrap(), "image/png");
    assert!(art_res.bytes().await.unwrap().starts_with(b"\x89PNG"));

    // Reject unknown tokens & traversal
    for bad in [
        "/api/art/0000000000000000",
        "/api/art/../../etc/passwd",
        "/api/art/not-valid-token",
    ] {
        let r = client.get(format!("{base}{bad}")).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "should reject {bad}");
    }

    // 4. Jellyfin wall (new tags on date_added, pagination)
    let jf: Value = client
        .get(format!("{base}/api/jellyfin?kind=movie&sort=date_added&offset=0&limit=10"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(jf["total"], 10);
    assert_eq!(jf["sort"], "date_added");
    let items = jf["items"].as_array().unwrap();
    assert_eq!(items[0]["watched"], true);
    assert_eq!(items[0]["tag"], ""); // watched item never gets "new"
    assert_eq!(items[1]["tag"], "new");
    assert_eq!(items[7]["tag"], "new");
    assert_eq!(items[8]["tag"], ""); // past first 8

    let jf_title: Value = client
        .get(format!("{base}/api/jellyfin?kind=movie&sort=title&offset=0&limit=5"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(jf_title["items"].as_array().unwrap().len(), 5);
    assert_eq!(jf_title["items"][1]["tag"], ""); // no "new" tag when not date_added

    // 5. Trex browse & search
    let tb: Value = client
        .get(format!("{base}/api/trex/browse?kind=movie"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tb["trending"][0]["rank"], 1);
    assert_eq!(tb["trending"][1]["rank"], 2);
    assert_eq!(tb["categories"].as_array().unwrap().len(), 2);
    assert!(tb["years"].as_array().unwrap().contains(&json!(1999)));

    let ts: Value = client
        .get(format!("{base}/api/trex/search?kind=movie&text=matrix&year=1999"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ts["total"], 1);
    assert_eq!(ts["items"][0]["title"], "The Matrix");

    // 6. Info & Episodes
    let info: Value = client
        .get(format!("{base}/api/info/jf/show/jfs1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info["title"], "Widow's Bay");
    assert_eq!(info["seasons"], json!([1, 2]));
    assert_eq!(info["episodes"].as_array().unwrap().len(), 2); // first season episodes included
    assert_eq!(info["play_label"], "Resume S1 · E2");

    let eps2: Value = client
        .get(format!("{base}/api/episodes/jf/jfs1/2"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(eps2["season"], 2);
    assert_eq!(eps2["episodes"][0]["title"], "Return");

    // 7. Live & Live Group
    let live: Value = client
        .get(format!("{base}/api/live"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(live["favourites"].as_array().unwrap().len(), 2);
    assert_eq!(live["favourites"][0]["now"]["title"], "Evening News");
    assert_eq!(live["favourites"][0]["next"]["title"], "Weather Tonight");
    assert!(!live["favourites"][0]["now"]["span"].as_str().unwrap().is_empty());
    assert!(live["epg_synced"].as_i64().is_some());

    let grp: Value = client
        .get(format!("{base}/api/live/group/g1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(grp["name"], "News");
    assert_eq!(grp["channels"].as_array().unwrap().len(), 1);

    // 8. Play endpoints
    let p_jf: Value = client
        .get(format!("{base}/api/play/jf/show/jfs1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(p_jf["url"], "/stream/jf/jfe2");
    assert_eq!(p_jf["fallback_url"], "/stream/jf/jfe2/hls");
    assert_eq!(p_jf["live"], false);

    let p_tx: Value = client
        .get(format!("{base}/api/play/trex/movie/501"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(p_tx["url"], "/stream/trex/movie/501");
    assert_eq!(p_tx["fallback_url"], "/stream/trex/movie/501/aac");

    let p_live: Value = client
        .get(format!("{base}/api/play/live/channel/7001"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(p_live["url"], "/stream/live/7001.m3u8");
    assert_eq!(p_live["fallback_url"], "/stream/live/7001.ts");
    assert_eq!(p_live["live"], true);
    assert_eq!(p_live["title"], "BBC One HD");

    // 9. Mutations: My List, Progress, Watched
    let ml1: Value = client
        .post(format!("{base}/api/mylist"))
        .json(&json!({"source": "trex", "kind": "movie", "id": "501"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ml1["in_my_list"], true);
    let ml2: Value = client
        .post(format!("{base}/api/mylist"))
        .json(&json!({"source": "trex", "kind": "movie", "id": "501"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ml2["in_my_list"], false);

    let pr: Value = client
        .post(format!("{base}/api/progress"))
        .json(&json!({
            "source": "trex",
            "kind": "movie",
            "id": "501",
            "position_secs": 1200.0,
            "duration_secs": 6000.0,
            "paused": false,
            "event": "progress",
            "play_session_id": "sess-1"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pr["ok"], true);
    let info_tx: Value = client
        .get(format!("{base}/api/info/trex/movie/501"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info_tx["resume_secs"], 1200);
    assert_eq!(info_tx["play_label"], "Resume");

    let wt: Value = client
        .post(format!("{base}/api/watched"))
        .json(&json!({"source": "trex", "kind": "movie", "id": "501", "watched": true}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(wt["ok"], true);
    let info_tx2: Value = client
        .get(format!("{base}/api/info/trex/movie/501"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info_tx2["watched"], true);

    // 10. System info
    let sys: Value = client
        .get(format!("{base}/api/system"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(sys["version"].as_str().is_some());
    assert!(sys["last_sync"].as_str().unwrap().starts_with("Today"));
}

#[tokio::test]
async fn streaming_proxy_range_hls_m3u8_credential_rewriting_and_no_report() {
    // Mock upstream server acting as both Jellyfin and Xtream provider.
    let played_hits = Arc::new(AtomicUsize::new(0));
    let played_hits_cl = played_hits.clone();

    let upstream = Router::new()
        .route(
            "/Videos/{id}/stream",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if !auth.contains("Token=\"SUPER_SECRET_JF_TOKEN\"") {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                let data = b"0123456789abcdefghij";
                if let Some(r) = headers.get("range").and_then(|v| v.to_str().ok()) {
                    if r == "bytes=4-9" {
                        return Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header(header::CONTENT_TYPE, "video/mp4")
                            .header(header::CONTENT_LENGTH, "6")
                            .header(header::CONTENT_RANGE, "bytes 4-9/20")
                            .header(header::ACCEPT_RANGES, "bytes")
                            .body(Body::from(&data[4..10]))
                            .unwrap();
                    }
                }
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "video/mp4")
                    .header(header::ACCEPT_RANGES, "bytes")
                    .body(Body::from(&data[..]))
                    .unwrap()
            }),
        )
        .route(
            "/Videos/{id}/master.m3u8",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if !auth.contains("Token=\"SUPER_SECRET_JF_TOKEN\"") {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                let body = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=3000000\nmain.m3u8?MediaSourceId=jfm1&api_key=SUPER_SECRET_JF_TOKEN\n";
                (
                    [(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")],
                    body,
                )
                    .into_response()
            }),
        )
        .route(
            "/Videos/{id}/main.m3u8",
            get(|| async move {
                let body = "#EXTM3U\n#EXTINF:6.0,\nseg0.ts?api_key=SUPER_SECRET_JF_TOKEN\n";
                (
                    [(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")],
                    body,
                )
                    .into_response()
            }),
        )
        .route(
            "/Videos/{id}/seg0.ts",
            get(|| async move { ([(header::CONTENT_TYPE, "video/mp2t")], "TS-DATA").into_response() }),
        )
        .route(
            "/UserPlayedItems/{id}",
            post(move || {
                let c = played_hits_cl.clone();
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    StatusCode::OK
                }
            }),
        )
        .route(
            "/UserPlayedItems/{id}",
            delete(|| async move { StatusCode::OK }),
        )
        .route(
            "/movie/secretuser/secretpass/{file}",
            get(|| async move {
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "video/x-matroska")
                    .header(header::ACCEPT_RANGES, "bytes")
                    .body(Body::from("TREX-MOVIE-BYTES"))
                    .unwrap()
            }),
        )
        .route(
            "/live/secretuser/secretpass/7001.m3u8",
            get(|| async move {
                let body = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-KEY:METHOD=AES-128,URI=\"/live/secretuser/secretpass/key.bin\"\n#EXTINF:4.0,\nseg_001.ts?username=secretuser&password=secretpass\n";
                (
                    [(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")],
                    body,
                )
                    .into_response()
            }),
        )
        .route(
            "/live/secretuser/secretpass/seg_001.ts",
            get(|| async move {
                ([(header::CONTENT_TYPE, "video/mp2t")], "LIVE-TS-CHUNK").into_response()
            }),
        )
        .route(
            "/live/secretuser/secretpass/7001.ts",
            get(|| async move {
                ([(header::CONTENT_TYPE, "video/mp2t")], "RAW-LIVE-TS").into_response()
            }),
        )
        .route(
            "/live/secretuser/secretpass/{other}",
            get(|AxumPath(_): AxumPath<String>| async move { "OK" }),
        );

    let up_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    let up_base = format!("http://{up_addr}");
    tokio::spawn(async move {
        let _ = axum::serve(up_listener, upstream).await;
    });

    let tmp = tempfile::tempdir().unwrap();
    let img_path = tmp.path().join("p.jpg");
    std::fs::write(&img_path, b"\xFF\xD8\xFFfake").unwrap();

    let cfg = Config {
        jellyfin: JellyfinConfig {
            url: up_base.clone(),
            token: "SUPER_SECRET_JF_TOKEN".into(),
            user_id: "u1".into(),
            libraries: Vec::new(),
        },
        xtream: XtreamConfig {
            base_url: up_base.clone(),
            username: "secretuser".into(),
            password: "secretpass".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let http = ember_data::clients::http_client();
    let jf = Jellyfin::new(http.clone(), &cfg.jellyfin);
    let xt = Xtream::new(http.clone(), &cfg.xtream);

    let store = populated_store(&img_path);
    let state = AppState::new(
        store,
        cfg,
        jf,
        xt,
        None,
        StateOptions {
            no_report: true, // test --no-report suppresses upstream Jellyfin calls
            ..Default::default()
        },
    );
    let base = spawn_app(state).await;
    let client = reqwest::Client::new();

    // 1. Jellyfin direct stream with Range forwarding
    let res = client
        .get(format!("{base}/stream/jf/jfm1"))
        .header("Range", "bytes=4-9")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(res.headers().get("content-range").unwrap(), "bytes 4-9/20");
    assert_eq!(res.text().await.unwrap(), "456789");

    // 2. Jellyfin HLS master + nested playlist + segment rewrite (no api_key leaked)
    let master = client
        .get(format!("{base}/stream/jf/jfm1/hls"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!master.contains("SUPER_SECRET_JF_TOKEN"), "{master}");
    let sub_url = master
        .lines()
        .find(|l| l.starts_with("/stream/jf/jfm1/hls-seg?p="))
        .expect("rewritten sub-playlist");
    let sub = client
        .get(format!("{base}{sub_url}"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!sub.contains("SUPER_SECRET_JF_TOKEN"), "{sub}");
    let seg_url = sub
        .lines()
        .find(|l| l.starts_with("/stream/jf/jfm1/hls-seg?p="))
        .expect("rewritten segment");
    let seg = client
        .get(format!("{base}{seg_url}"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(seg, "TS-DATA");

    // Traversal rejected on hls-seg
    let bad = client
        .get(format!("{base}/stream/jf/jfm1/hls-seg?p=../../etc/passwd"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // 3. Trex VOD proxy
    let tx = client
        .get(format!("{base}/stream/trex/movie/501"))
        .send()
        .await
        .unwrap();
    assert_eq!(tx.status(), StatusCode::OK);
    assert_eq!(tx.text().await.unwrap(), "TREX-MOVIE-BYTES");

    // 4. Live .m3u8 credential rewriting
    let live_m3u8 = client
        .get(format!("{base}/stream/live/7001.m3u8"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!live_m3u8.contains("secretuser"), "leaked user: {live_m3u8}");
    assert!(!live_m3u8.contains("secretpass"), "leaked pass: {live_m3u8}");
    assert!(!live_m3u8.contains(&up_base), "leaked host: {live_m3u8}");
    assert!(
        live_m3u8.contains("URI=\"/stream/live-seg/"),
        "tag URI not rewritten: {live_m3u8}"
    );
    let live_seg_path = live_m3u8
        .lines()
        .find(|l| l.starts_with("/stream/live-seg/"))
        .expect("opaque live segment URL");
    let seg_bytes = client
        .get(format!("{base}{live_seg_path}"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(seg_bytes, "LIVE-TS-CHUNK");

    // Unknown live-seg token rejected
    let bad_seg = client
        .get(format!("{base}/stream/live-seg/000000000000000000000000"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_seg.status(), StatusCode::NOT_FOUND);

    // Live .ts direct stream
    let live_ts = client
        .get(format!("{base}/stream/live/7001.ts"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(live_ts, "RAW-LIVE-TS");

    // 5. --no-report prevents upstream Jellyfin watched report
    let w = client
        .post(format!("{base}/api/watched"))
        .json(&json!({"source": "jf", "kind": "movie", "id": "jfm2", "watched": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(w.status(), StatusCode::OK);
    assert_eq!(played_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn refreshes_indices_when_trex_gen_or_epg_sync_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let img_path = tmp.path().join("p.jpg");
    std::fs::write(&img_path, b"\xFF\xD8\xFF").unwrap();

    let store = populated_store(&img_path);
    let state = AppState::new(
        store,
        Config::default(),
        None,
        None,
        None,
        StateOptions::default(),
    );
    let base = spawn_app(state.clone()).await;
    let client = reqwest::Client::new();

    // Initial search sees "The Matrix"
    let s1: Value = client
        .get(format!("{base}/api/trex/search?kind=movie&text=inception"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(s1["total"], 0);

    // Simulate ember.service flipping trex_gen with a new catalogue + updating EPG
    {
        let mut store = state.store.lock().unwrap();
        let t = now();
        store
            .replace_trex_catalogue(&TrexCatalogue {
                categories: vec![],
                movies: vec![TrexMovieRow {
                    stream_id: 999,
                    title: "Inception".into(),
                    norm: "inception".into(),
                    mkey: "inception".into(),
                    year: Some(2010),
                    added: t,
                    ext: "mkv".into(),
                    name: "Inception".into(),
                    ..Default::default()
                }],
                series: vec![],
            })
            .unwrap();
        store
            .replace_epg(
                &[(
                    "bbc1.uk".into(),
                    vec![EpgRow {
                        start: t - 600,
                        stop: t + 1800,
                        title: "Breaking Update".into(),
                        description: String::new(),
                    }],
                )],
                &["bbc1.uk".into()],
                t + 1,
            )
            .unwrap();
    }

    // Search & live immediately pick up the refreshed indices
    let s2: Value = client
        .get(format!("{base}/api/trex/search?kind=movie&text=inception"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(s2["total"], 1);
    assert_eq!(s2["items"][0]["title"], "Inception");

    let live: Value = client
        .get(format!("{base}/api/live"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(live["favourites"][0]["now"]["title"], "Breaking Update");
}

#[tokio::test]
async fn static_web_dir_spa_fallback_and_assets_serving() {
    let tmp = tempfile::tempdir().unwrap();
    let web_dir = tmp.path().join("web");
    let assets_dir = tmp.path().join("assets");
    std::fs::create_dir_all(web_dir.join("js")).unwrap();
    std::fs::create_dir_all(assets_dir.join("fonts")).unwrap();
    std::fs::create_dir_all(assets_dir.join("icons")).unwrap();
    std::fs::write(web_dir.join("index.html"), "<html>Ember WebOS</html>").unwrap();
    std::fs::write(web_dir.join("js/app.js"), "console.log('ok');").unwrap();
    std::fs::write(assets_dir.join("fonts/inter.woff2"), b"WOFF2DATA").unwrap();
    std::fs::write(assets_dir.join("icons/play.svg"), "<svg/>").unwrap();

    let state = AppState::new(
        Store::open_in_memory().unwrap(),
        Config::default(),
        None,
        None,
        None,
        StateOptions {
            web_dir: Some(web_dir),
            assets_dir: Some(assets_dir),
            sample: true,
            ..Default::default()
        },
    );
    let base = spawn_app(state).await;
    let client = reqwest::Client::new();

    let idx = client.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(idx.status(), StatusCode::OK);
    assert_eq!(idx.text().await.unwrap(), "<html>Ember WebOS</html>");

    let spa = client.get(format!("{base}/info/jf/movie/123")).send().await.unwrap();
    assert_eq!(spa.status(), StatusCode::OK);
    assert_eq!(spa.text().await.unwrap(), "<html>Ember WebOS</html>");

    let js = client.get(format!("{base}/js/app.js")).send().await.unwrap();
    assert_eq!(js.status(), StatusCode::OK);
    assert!(js
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("javascript"));

    let font = client
        .get(format!("{base}/assets/fonts/inter.woff2"))
        .send()
        .await
        .unwrap();
    assert_eq!(font.status(), StatusCode::OK);
    assert_eq!(font.bytes().await.unwrap().as_ref(), b"WOFF2DATA");

    let icon = client
        .get(format!("{base}/assets/icons/play.svg"))
        .send()
        .await
        .unwrap();
    assert_eq!(icon.status(), StatusCode::OK);
    assert_eq!(icon.headers().get("content-type").unwrap(), "image/svg+xml");

    // Unknown /api/* still returns 404 (not index.html)
    let api_404 = client
        .get(format!("{base}/api/does-not-exist"))
        .send()
        .await
        .unwrap();
    assert_eq!(api_404.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sample_mode_endpoints_and_remote_art_cache() {
    // Mock remote image server for remote art download test
    let img_server = Router::new().route(
        "/poster.jpg",
        get(|| async move {
            (
                [(header::CONTENT_TYPE, "image/jpeg")],
                b"\xFF\xD8\xFFremote-jpeg".as_slice(),
            )
        }),
    );
    let img_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let img_addr = img_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(img_listener, img_server).await;
    });

    let tmp = tempfile::tempdir().unwrap();
    let state = AppState::new(
        Store::open_in_memory().unwrap(),
        Config::default(),
        None,
        None,
        None,
        StateOptions {
            sync_art_dir: Some(tmp.path().join("sync")),
            ui_art_dir: Some(tmp.path().join("ui")),
            sample: true,
            sample_dir: tmp.path().to_string_lossy().into_owned(),
            ..Default::default()
        },
    );
    let remote_art_path = {
        let mut reg = state.art.lock().unwrap();
        reg.register(&format!("http://{img_addr}/poster.jpg"))
    };
    let base = spawn_app(state).await;
    let client = reqwest::Client::new();

    // Sample home, jellyfin, trex browse/search, info, episodes, live, play, mylist
    let home: Value = client
        .get(format!("{base}/api/home"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(home["spotlight"].as_array().unwrap().len(), 5);
    assert!(!home["rows"].as_array().unwrap().is_empty());

    let jf: Value = client
        .get(format!("{base}/api/jellyfin?kind=movie&sort=date_added"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(jf["total"].as_u64().unwrap() >= 8);
    assert_eq!(jf["items"][0]["tag"], "new");

    let tb: Value = client
        .get(format!("{base}/api/trex/browse?kind=movie"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tb["trending"][0]["rank"], 1);

    let ts: Value = client
        .get(format!("{base}/api/trex/search?kind=movie&text=odyssey"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ts["total"], 1);

    let info: Value = client
        .get(format!("{base}/api/info/jf/show/jf-widows-bay"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info["title"], "Widow's Bay");
    assert!(!info["episodes"].as_array().unwrap().is_empty());

    let live: Value = client
        .get(format!("{base}/api/live"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!live["favourites"].as_array().unwrap().is_empty());

    let grp: Value = client
        .get(format!("{base}/api/live/group/news"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(grp["name"], "News");

    let play: Value = client
        .get(format!("{base}/api/play/live/channel/101"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(play["url"], "/stream/live/101.m3u8");
    assert_eq!(play["live"], true);

    let ml: Value = client
        .post(format!("{base}/api/mylist"))
        .json(&json!({"source": "jf", "kind": "movie", "id": "jf-saltburn"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ml["in_my_list"], true);

    // Remote art download + caching
    let img = client
        .get(format!("{base}{remote_art_path}"))
        .send()
        .await
        .unwrap();
    assert_eq!(img.status(), StatusCode::OK);
    assert_eq!(img.headers().get("content-type").unwrap(), "image/jpeg");
    assert!(img.bytes().await.unwrap().starts_with(b"\xFF\xD8\xFF"));
}

#[tokio::test]
async fn find_subtitles_invalid_kind_and_unconfigured() {
    let tmp = tempfile::tempdir().unwrap();
    let img_path = tmp.path().join("p.jpg");
    std::fs::write(&img_path, b"\xFF\xD8\xFFfake").unwrap();

    let state = AppState::new(
        populated_store(&img_path),
        Config::default(),
        None,
        None,
        None,
        StateOptions::default(),
    );
    let base = spawn_app(state).await;
    let client = reqwest::Client::new();

    // Invalid kind -> 400 Bad Request
    let bad = client
        .post(format!("{base}/api/subtitles/find/show/123"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // Bazarr not configured -> 200 with status == "unavailable"
    let unavail = client
        .post(format!("{base}/api/subtitles/find/movie/jfm0"))
        .send()
        .await
        .unwrap();
    assert_eq!(unavail.status(), StatusCode::OK);
    let body: Value = unavail.json().await.unwrap();
    assert_eq!(body["status"], "unavailable");
}

#[tokio::test]
async fn find_subtitles_end_to_end_movie() {
    use std::sync::atomic::AtomicBool;

    let downloaded = Arc::new(AtomicBool::new(false));
    let dl_patch = downloaded.clone();
    let dl_jf = downloaded.clone();

    let mock_bazarr = Router::new()
        .route(
            "/api/movies",
            get(|headers: HeaderMap| async move {
                assert_eq!(
                    headers.get("x-api-key").and_then(|v| v.to_str().ok()),
                    Some("BAZARR_TEST_KEY")
                );
                axum::Json(json!({
                    "data": [{
                        "radarrId": 42,
                        "tmdbId": 550,
                        "imdbId": "tt0137523",
                        "title": "Fight Club",
                        "year": 1999,
                        "missing_subtitles": [
                            {"code2": "en", "forced": false, "hi": false}
                        ]
                    }]
                }))
            }),
        )
        .route(
            "/api/movies/subtitles",
            patch(move |headers: HeaderMap| {
                let dl = dl_patch.clone();
                async move {
                    assert_eq!(
                        headers.get("x-api-key").and_then(|v| v.to_str().ok()),
                        Some("BAZARR_TEST_KEY")
                    );
                    dl.store(true, Ordering::SeqCst);
                    StatusCode::NO_CONTENT
                }
            }),
        );
    let bazarr_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bazarr_addr = bazarr_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(bazarr_listener, mock_bazarr).await;
    });

    let mock_jf = Router::new()
        .route(
            "/Items/m1/Refresh",
            post(|| async { StatusCode::NO_CONTENT }),
        )
        .route(
            "/Items/m1/PlaybackInfo",
            get(move || {
                let dl = dl_jf.clone();
                async move {
                    let streams = if dl.load(Ordering::SeqCst) {
                        json!([{
                            "Index": 3,
                            "Type": "Subtitle",
                            "IsTextSubtitleStream": true,
                            "Language": "eng",
                            "DisplayTitle": "English",
                            "Codec": "srt",
                            "IsExternal": true
                        }])
                    } else {
                        json!([])
                    };
                    axum::Json(json!({
                        "MediaSources": [{
                            "MediaStreams": streams
                        }]
                    }))
                }
            }),
        );
    let jf_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let jf_addr = jf_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(jf_listener, mock_jf).await;
    });

    let mut store = Store::open_in_memory().unwrap();
    store
        .upsert_jellyfin(
            &[JellyfinItemRow {
                id: "m1".into(),
                kind: "movie".into(),
                title: "Fight Club".into(),
                sort_name: "Fight Club".into(),
                year: Some(1999),
                imdb: Some("tt0137523".into()),
                tmdb: Some("550".into()),
                runtime_secs: 8340,
                date_added: now(),
                ..Default::default()
            }],
            &[],
        )
        .unwrap();

    let cfg = Config {
        jellyfin: JellyfinConfig {
            url: format!("http://{jf_addr}"),
            token: "JF_TEST_TOKEN".into(),
            user_id: "u1".into(),
            libraries: Vec::new(),
        },
        bazarr: BazarrConfig {
            url: format!("http://{bazarr_addr}"),
            api_key: "BAZARR_TEST_KEY".into(),
            languages: vec!["en".into()],
        },
        ..Default::default()
    };
    let http = ember_data::clients::http_client();
    let jf = Jellyfin::new(http, &cfg.jellyfin);
    let state = AppState::new(store, cfg, jf, None, None, StateOptions::default());
    let base = spawn_app(state).await;
    let client = reqwest::Client::new();

    // GET /api/play/jf/movie/m1 should advertise can_find_subtitles = true
    let play_resp: Value = client
        .get(format!("{base}/api/play/jf/movie/m1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(play_resp["can_find_subtitles"], true);

    // POST /api/subtitles/find/movie/m1 -> found with newly discovered SubtitleDto
    let find_resp = client
        .post(format!("{base}/api/subtitles/find/movie/m1"))
        .send()
        .await
        .unwrap();
    assert_eq!(find_resp.status(), StatusCode::OK);
    let body: Value = find_resp.json().await.unwrap();
    assert_eq!(body["status"], "found");
    assert_eq!(body["message"], "Added English subtitle");
    assert_eq!(body["added"].as_array().unwrap().len(), 1);
    assert_eq!(body["added"][0]["index"], 3);
    assert_eq!(body["added"][0]["lang"], "eng");
    assert_eq!(body["added"][0]["title"], "English");
    assert_eq!(body["added"][0]["url"], "/stream/jf/m1/sub/3");
    assert_eq!(body["subtitles"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn trex_find_subtitles_and_srt_to_vtt_proxy() {
    let os_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let os_addr = os_listener.local_addr().unwrap();
    let srt_url = format!("http://{os_addr}/subs/matrix.srt");
    let tr_srt_url = format!("http://{os_addr}/subs/matrix-tr.srt");

    let mock_os = Router::new()
        .route(
            "/subtitles/movie/tt0133093.json",
            get(move || {
                let srt_url = srt_url.clone();
                let tr_srt_url = tr_srt_url.clone();
                async move {
                    axum::Json(json!({
                        "subtitles": [
                            { "lang": "eng", "url": srt_url },
                            { "lang": "tur", "url": tr_srt_url }
                        ]
                    }))
                }
            }),
        )
        .route(
            "/subs/matrix.srt",
            get(|| async { "1\r\n00:00:01,000 --> 00:00:03,500\r\nHello Neo\r\n" }),
        )
        .route(
            "/subs/matrix-tr.srt",
            get(|| async { "1\r\n00:00:01,000 --> 00:00:03,500\r\nMerhaba Neo\r\n" }),
        );
    tokio::spawn(async move {
        let _ = axum::serve(os_listener, mock_os).await;
    });

    let mut store = Store::open_in_memory().unwrap();
    let cat = TrexCatalogue {
        categories: vec![],
        movies: vec![TrexMovieRow {
            stream_id: 101,
            title: "The Matrix".into(),
            norm: "the matrix".into(),
            mkey: "matrix".into(),
            year: Some(1999),
            tmdb: Some("603".into()),
            rating: None,
            icon: String::new(),
            added: 1,
            ext: "mkv".into(),
            name: "The Matrix".into(),
            pref: 0,
            categories: vec![],
        }],
        series: vec![],
    };
    store.replace_trex_catalogue(&cat).unwrap();
    store
        .put_trex_details(
            "movie",
            "101",
            &json!({ "info": { "imdb_id": "tt0133093" } }),
            None,
        )
        .unwrap();

    let cfg = Config {
        bazarr: BazarrConfig {
            languages: vec!["en".into()],
            ..Default::default()
        },
        ..Default::default()
    };
    let mut state = AppState::new(
        store,
        cfg,
        None,
        None,
        None,
        StateOptions::default(),
    );
    Arc::get_mut(&mut state).unwrap().opensubtitles_base = Some(format!("http://{os_addr}"));
    let base = spawn_app(state).await;
    let client = reqwest::Client::new();

    // GET /api/play/trex/movie/101 should advertise can_find_subtitles = true
    let play_resp: Value = client
        .get(format!("{base}/api/play/trex/movie/101"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(play_resp["can_find_subtitles"], true);

    // POST /api/subtitles/find/trex/movie/101 -> found with /stream/sub/{token}
    let find_resp = client
        .post(format!("{base}/api/subtitles/find/trex/movie/101"))
        .send()
        .await
        .unwrap();
    assert_eq!(find_resp.status(), StatusCode::OK);
    let body: Value = find_resp.json().await.unwrap();
    assert_eq!(body["status"], "found");
    assert_eq!(body["message"], "Added English subtitle");
    let sub_url = body["added"][0]["url"].as_str().unwrap();
    assert!(sub_url.starts_with("/stream/sub/"), "unexpected url: {sub_url}");
    assert_eq!(body["added"][0]["lang"], "en");
    assert_eq!(body["added"][0]["title"], "English");
    assert_eq!(body["added"][0]["index"], -1);

    // GET /stream/sub/{token} -> 200 OK, text/vtt; charset=utf-8, valid WEBVTT with dot timestamps
    let vtt_resp = client
        .get(format!("{base}{sub_url}"))
        .send()
        .await
        .unwrap();
    assert_eq!(vtt_resp.status(), StatusCode::OK);
    assert_eq!(
        vtt_resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/vtt; charset=utf-8")
    );
    let vtt_body = vtt_resp.text().await.unwrap();
    assert!(vtt_body.starts_with("WEBVTT\n\n"), "body: {vtt_body:?}");
    assert!(
        vtt_body.contains("00:00:01.000 --> 00:00:03.500"),
        "body: {vtt_body:?}"
    );
    assert!(vtt_body.contains("Hello Neo"), "body: {vtt_body:?}");

    // Profile 2 (Nur, Turkish default) prioritizes Turkish even when config only lists "en".
    let nur_resp: Value = client
        .post(format!("{base}/api/subtitles/find/trex/movie/101?profile=2"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(nur_resp["status"], "found");
    assert_eq!(nur_resp["added"][0]["lang"], "tr");
    assert_eq!(nur_resp["added"][0]["title"], "Turkish");
}

#[tokio::test]
async fn subtitle_sync_validation_and_synced_stream_cache() {
    let store = Store::open_in_memory().unwrap();
    let cfg = Config::default();
    let state = AppState::new(store, cfg, None, None, None, StateOptions::default());
    let token = {
        let mut cache = state.synced_subs.lock().unwrap();
        cache.insert("WEBVTT\n\n00:00:05.000 --> 00:00:07.000\nSynced line\n".into())
    };
    let base = spawn_app(state).await;
    let client = reqwest::Client::new();

    // GET /stream/sub-synced/{token} -> 200 OK, text/vtt; charset=utf-8
    let resp = client
        .get(format!("{base}/stream/sub-synced/{token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/vtt; charset=utf-8")
    );
    let body = resp.text().await.unwrap();
    assert!(body.contains("Synced line"), "body: {body:?}");

    // Unknown or malformed token -> 404
    let miss = client
        .get(format!("{base}/stream/sub-synced/not-a-valid-token"))
        .send()
        .await
        .unwrap();
    assert_eq!(miss.status(), StatusCode::NOT_FOUND);

    // POST /api/subtitles/sync with external URL (SSRF attempt) -> 400 Bad Request
    let ssrf = client
        .post(format!("{base}/api/subtitles/sync/jf/movie/m1"))
        .json(&serde_json::json!({
            "url": "http://169.254.169.254/latest/meta-data/",
            "position_secs": 120.0
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ssrf.status(), StatusCode::BAD_REQUEST);

    // Invalid source/kind -> 400 Bad Request
    let bad = client
        .post(format!("{base}/api/subtitles/sync/live/channel/1"))
        .json(&serde_json::json!({ "url": format!("/stream/sub-synced/{token}") }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
}
