//! Profiles over HTTP: the `profile=` query parameter, `/api/profiles*`, per-profile
//! isolation, `PlayDto.next/autoplay`, autoplay's `finished` progress and the owner-only
//! Jellyfin `set_played` — against a real on-disk SQLite store, plus `--sample` parity.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use ember_data::clients::jellyfin::Jellyfin;
use ember_data::config::{Config, JellyfinConfig};
use ember_data::store::write::{JellyfinEpisodeRow, JellyfinItemRow, TrexCatalogue, TrexMovieRow};
use ember_data::store::{now, Store};
use ember_web::router;
use ember_web::state::{AppState, StateOptions};
use reqwest::Client;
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

/// A fresh on-disk store: one Jellyfin movie, a Jellyfin show with 3 episodes over 2
/// seasons, one Trex movie. No watch state.
fn disk_store(dir: &std::path::Path) -> Store {
    let art = dir.join("thumb.png");
    std::fs::write(&art, b"\x89PNG\r\n\x1a\nfake").unwrap();
    let art = art.to_string_lossy().into_owned();
    let mut store = Store::open(&dir.join("ember.db")).unwrap();
    let t = now();
    let items = vec![
        JellyfinItemRow {
            id: "jfm1".into(),
            kind: "movie".into(),
            title: "JF Movie".into(),
            sort_name: "JF Movie".into(),
            year: Some(2020),
            runtime_secs: 7200,
            date_added: t,
            poster: art.clone(),
            backdrop: art.clone(),
            ..Default::default()
        },
        JellyfinItemRow {
            id: "jfs1".into(),
            kind: "show".into(),
            title: "Widow's Bay".into(),
            sort_name: "Widow's Bay".into(),
            year: Some(2026),
            season_count: 2,
            date_added: t,
            poster: art.clone(),
            backdrop: art.clone(),
            ..Default::default()
        },
    ];
    let ep = |id: &str, season: i32, episode: i32, title: &str| JellyfinEpisodeRow {
        id: id.into(),
        series_id: "jfs1".into(),
        series_name: "Widow's Bay".into(),
        season,
        episode,
        title: title.into(),
        runtime_secs: 3000,
        thumb: art.clone(),
        ..Default::default()
    };
    let eps = vec![
        ep("jfe1", 1, 1, "Arrival"),
        ep("jfe2", 1, 2, "Low Tide"),
        ep("jfe3", 2, 1, "Return"),
    ];
    store.replace_jellyfin_library(&items, &eps).unwrap();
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
                icon: art.clone(),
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

async fn real_app(tmp: &tempfile::TempDir, cfg: Config, jf: Option<Jellyfin>) -> String {
    let state = AppState::new(
        disk_store(tmp.path()),
        cfg,
        jf,
        None,
        None,
        StateOptions {
            sync_art_dir: Some(tmp.path().join("sync-art")),
            ui_art_dir: Some(tmp.path().join("ui-art")),
            ..Default::default()
        },
    );
    spawn_app(state).await
}

async fn sample_app(tmp: &tempfile::TempDir) -> String {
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
    spawn_app(state).await
}

async fn get(c: &Client, url: String) -> (StatusCode, Value) {
    let r = c.get(url).send().await.unwrap();
    let st = r.status();
    (st, r.json().await.unwrap_or(Value::Null))
}

async fn post_json(c: &Client, url: String, body: Value) -> (StatusCode, Value) {
    let r = c.post(url).json(&body).send().await.unwrap();
    let st = r.status();
    (st, r.json().await.unwrap_or(Value::Null))
}

async fn delete(c: &Client, url: String) -> (StatusCode, Value) {
    let r = c.delete(url).send().await.unwrap();
    let st = r.status();
    (st, r.json().await.unwrap_or(Value::Null))
}

fn row<'a>(home: &'a Value, id: &str) -> Option<&'a Value> {
    home["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id)
}

fn row_has(home: &Value, row_id: &str, item_id: &str) -> bool {
    row(home, row_id).is_some_and(|r| {
        r["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["item"]["id"] == item_id)
    })
}

#[tokio::test]
async fn missing_profile_is_default_and_unknown_or_garbage_is_404() {
    let tmp = tempfile::tempdir().unwrap();
    let base = real_app(&tmp, Config::default(), None).await;
    let c = Client::new();

    // Missing → default; explicit 1 works too; coexists with handlers' own query params.
    assert_eq!(get(&c, format!("{base}/api/home")).await.0, StatusCode::OK);
    assert_eq!(
        get(&c, format!("{base}/api/home?profile=1")).await.0,
        StatusCode::OK
    );
    let (st, v) = get(
        &c,
        format!("{base}/api/jellyfin?kind=movie&profile=1&sort=title"),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["sort"], "title");
    assert_eq!(
        get(
            &c,
            format!("{base}/api/trex/search?kind=movie&text=matrix&profile=1")
        )
        .await
        .1["total"],
        1
    );

    for q in [
        "profile=99",
        "profile=abc",
        "profile=",
        "profile=1&profile=2",
    ] {
        for path in [
            "/api/home",
            "/api/jellyfin?kind=movie",
            "/api/trex/browse?kind=movie",
            "/api/info/jf/movie/jfm1",
            "/api/episodes/jf/jfs1/1",
            "/api/play/jf/movie/jfm1",
        ] {
            let sep = if path.contains('?') { '&' } else { '?' };
            let (st, v) = get(&c, format!("{base}{path}{sep}{q}")).await;
            assert_eq!(st, StatusCode::NOT_FOUND, "{path} {q}");
            assert_eq!(v, json!({"error": "unknown_profile"}), "{path} {q}");
        }
    }
    let item = json!({"source": "trex", "kind": "movie", "id": "501"});
    for path in ["/api/mylist", "/api/progress", "/api/watched"] {
        let mut body = item.clone();
        body["watched"] = json!(true);
        let (st, v) = post_json(&c, format!("{base}{path}?profile=7"), body).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(v["error"], "unknown_profile");
    }
    // Nothing was written for the default profile by the rejected requests.
    let (_, info) = get(&c, format!("{base}/api/info/trex/movie/501")).await;
    assert_eq!(info["in_my_list"], false);
    assert_eq!(info["watched"], false);

    // Profile endpoints ignore a stale `profile=` (the picker must still load).
    let (st, list) = get(&c, format!("{base}/api/profiles?profile=99")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn my_list_and_progress_are_per_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let base = real_app(&tmp, Config::default(), None).await;
    let c = Client::new();

    let (st, p3) = post_json(&c, format!("{base}/api/profiles"), json!({"name": "Kids"})).await;
    assert_eq!(st, StatusCode::CREATED);
    let id3 = p3["id"].as_i64().unwrap();
    assert_eq!(id3, 3);
    assert_eq!(p3["color"], 2, "next palette colour when none is given");

    let (_, ml) = post_json(
        &c,
        format!("{base}/api/mylist?profile={id3}"),
        json!({"source": "trex", "kind": "movie", "id": "501"}),
    )
    .await;
    assert_eq!(ml["in_my_list"], true);
    let (_, pr) = post_json(
        &c,
        format!("{base}/api/progress?profile={id3}"),
        json!({"source": "jf", "kind": "movie", "id": "jfm1", "position_secs": 1800.0,
               "duration_secs": 7200.0, "event": "stop"}),
    )
    .await;
    assert_eq!(pr["ok"], true);

    // Profile 3 sees both.
    let (_, info3) = get(&c, format!("{base}/api/info/trex/movie/501?profile={id3}")).await;
    assert_eq!(info3["in_my_list"], true);
    let (_, jf3) = get(&c, format!("{base}/api/info/jf/movie/jfm1?profile={id3}")).await;
    assert_eq!(jf3["resume_secs"], 1800);
    let (_, home3) = get(&c, format!("{base}/api/home?profile={id3}")).await;
    assert!(row_has(&home3, "my_list", "501"), "{home3}");
    assert!(row_has(&home3, "continue", "jfm1"), "{home3}");
    let (_, play3) = get(&c, format!("{base}/api/play/jf/movie/jfm1?profile={id3}")).await;
    assert_eq!(play3["resume_secs"], 1800);

    // Profile 1 (explicit and implicit) sees neither.
    for q in ["", "?profile=1"] {
        let (_, info1) = get(&c, format!("{base}/api/info/trex/movie/501{q}")).await;
        assert_eq!(info1["in_my_list"], false);
        let (_, jf1) = get(&c, format!("{base}/api/info/jf/movie/jfm1{q}")).await;
        assert_eq!(jf1["resume_secs"], 0);
        let (_, home1) = get(&c, format!("{base}/api/home{q}")).await;
        assert!(!row_has(&home1, "my_list", "501"), "{home1}");
        assert!(!row_has(&home1, "continue", "jfm1"), "{home1}");
        let (_, play1) = get(&c, format!("{base}/api/play/jf/movie/jfm1{q}")).await;
        assert_eq!(play1["resume_secs"], 0);
    }

    // Trex progress is recorded for the active profile too.
    post_json(
        &c,
        format!("{base}/api/progress?profile={id3}"),
        json!({"source": "trex", "kind": "movie", "id": "501", "position_secs": 1200.0,
               "duration_secs": 6000.0}),
    )
    .await;
    assert_eq!(
        get(&c, format!("{base}/api/info/trex/movie/501?profile={id3}"))
            .await
            .1["resume_secs"],
        1200
    );
    assert_eq!(
        get(&c, format!("{base}/api/info/trex/movie/501")).await.1["resume_secs"],
        0
    );

    // Deleting profile 3 makes its id unknown.
    assert_eq!(
        delete(&c, format!("{base}/api/profiles/{id3}")).await.0,
        StatusCode::NO_CONTENT
    );
    let (st, v) = get(&c, format!("{base}/api/home?profile={id3}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(v["error"], "unknown_profile");
}

#[tokio::test]
async fn profiles_crud_and_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let base = real_app(&tmp, Config::default(), None).await;
    let c = Client::new();

    let (st, list) = get(&c, format!("{base}/api/profiles")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        list,
        json!([
            {"id": 1, "name": "Han", "color": 0, "has_pin": false, "autoplay": true, "subtitle_lang": "en"},
            {"id": 2, "name": "Nur", "color": 1, "has_pin": false, "autoplay": true, "subtitle_lang": "tr"}
        ])
    );

    let (st, p) = post_json(
        &c,
        format!("{base}/api/profiles"),
        json!({"name": "  Kids  ", "color": 3}),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(
        p,
        json!({"id": 3, "name": "Kids", "color": 3, "has_pin": false, "autoplay": true, "subtitle_lang": "en"})
    );

    for bad in [json!({"name": "   "}), json!({"name": "x".repeat(25)})] {
        let (st, v) = post_json(&c, format!("{base}/api/profiles"), bad).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(v["error"], "invalid_name");
    }
    let (st, v) = post_json(
        &c,
        format!("{base}/api/profiles"),
        json!({"name": "BadLang", "subtitle_lang": "fr"}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"], "invalid_subtitle_lang");

    let (st, _) = post_json(&c, format!("{base}/api/profiles"), json!({"color": 1})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "missing name");

    let (st, p) = post_json(
        &c,
        format!("{base}/api/profiles/3"),
        json!({"name": "Kiddos", "color": 9, "autoplay": false, "subtitle_lang": "tr"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        p,
        json!({"id": 3, "name": "Kiddos", "color": 1, "has_pin": false, "autoplay": false, "subtitle_lang": "tr"})
    );
    // A bad name or bad subtitle_lang changes nothing, not even the other fields.
    let (st, v) = post_json(
        &c,
        format!("{base}/api/profiles/3"),
        json!({"name": "", "color": 5}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"], "invalid_name");
    let (st, v) = post_json(
        &c,
        format!("{base}/api/profiles/3"),
        json!({"color": 5, "subtitle_lang": "de"}),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"], "invalid_subtitle_lang");
    let (_, list) = get(&c, format!("{base}/api/profiles")).await;
    assert_eq!(list[2]["name"], "Kiddos");
    assert_eq!(list[2]["color"], 1);
    assert_eq!(list[2]["subtitle_lang"], "tr");

    // /api/play exposes the active profile's default_subtitle_lang.
    let (_, play_han) = get(&c, format!("{base}/api/play/jf/movie/jfm1?profile=1")).await;
    assert_eq!(play_han["default_subtitle_lang"], "en");
    let (_, play_nur) = get(&c, format!("{base}/api/play/jf/movie/jfm1?profile=2")).await;
    assert_eq!(play_nur["default_subtitle_lang"], "tr");
    let (_, play_live) = get(&c, format!("{base}/api/play/live/channel/100?profile=2")).await;
    assert_eq!(play_live["default_subtitle_lang"], Value::Null);

    for path in ["/api/profiles/42", "/api/profiles/abc"] {
        let (st, v) = post_json(&c, format!("{base}{path}"), json!({"autoplay": true})).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(v, json!({"error": "not_found"}));
    }
    let (st, v) = delete(&c, format!("{base}/api/profiles/1")).await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(v, json!({"error": "cannot_delete_default"}));
    assert_eq!(
        delete(&c, format!("{base}/api/profiles/3")).await.0,
        StatusCode::NO_CONTENT
    );
    let (st, v) = delete(&c, format!("{base}/api/profiles/3")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(v["error"], "not_found");
    assert_eq!(
        get(&c, format!("{base}/api/profiles"))
            .await
            .1
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // DELETE is allowed by CORS.
    let pre = c
        .request(reqwest::Method::OPTIONS, format!("{base}/api/profiles/2"))
        .send()
        .await
        .unwrap();
    assert!(pre
        .headers()
        .get("access-control-allow-methods")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("DELETE"));
}

#[tokio::test]
async fn pin_set_change_remove_and_unlock() {
    let tmp = tempfile::tempdir().unwrap();
    let base = real_app(&tmp, Config::default(), None).await;
    let c = Client::new();
    post_json(&c, format!("{base}/api/profiles"), json!({"name": "Kids"})).await;
    let pin_url = format!("{base}/api/profiles/2/pin");
    let unlock_url = format!("{base}/api/profiles/2/unlock");

    // No PIN yet: unlock always passes; a bad format is 400.
    assert_eq!(
        post_json(&c, unlock_url.clone(), json!({"pin": "0000"}))
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    for bad in ["12", "12a4", "12345"] {
        let (st, v) = post_json(&c, pin_url.clone(), json!({"pin": bad})).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(v["error"], "invalid_pin");
    }
    assert_eq!(
        post_json(&c, pin_url.clone(), json!({"pin": "1234"}))
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let (_, list) = get(&c, format!("{base}/api/profiles")).await;
    assert_eq!(list[1]["has_pin"], true);
    assert!(!list.to_string().contains("1234"));
    assert!(list[1].get("pin").is_none());

    // Changing needs the current PIN.
    for body in [
        json!({"pin": "5678"}),
        json!({"current": "9999", "pin": "5678"}),
    ] {
        let (st, v) = post_json(&c, pin_url.clone(), body).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_eq!(v, json!({"error": "wrong_pin"}));
    }
    assert_eq!(
        post_json(
            &c,
            pin_url.clone(),
            json!({"current": "1234", "pin": "5678"})
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );

    let (st, v) = post_json(&c, unlock_url.clone(), json!({"pin": "1234"})).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(v["error"], "wrong_pin");
    assert_eq!(
        post_json(&c, unlock_url.clone(), json!({"pin": "5678"}))
            .await
            .0,
        StatusCode::NO_CONTENT
    );

    // Removing needs it too.
    assert_eq!(
        post_json(&c, pin_url.clone(), json!({"pin": ""})).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_json(&c, pin_url.clone(), json!({"current": "5678", "pin": ""}))
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        get(&c, format!("{base}/api/profiles")).await.1[1]["has_pin"],
        false
    );

    let (st, v) = post_json(
        &c,
        format!("{base}/api/profiles/9/unlock"),
        json!({"pin": "1"}),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(v["error"], "not_found");
}

#[tokio::test]
async fn play_reports_next_episode_and_autoplay() {
    let tmp = tempfile::tempdir().unwrap();
    let base = real_app(&tmp, Config::default(), None).await;
    let c = Client::new();

    let (st, p) = get(&c, format!("{base}/api/play/jf/episode/jfe2")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p["autoplay"], true);
    let next = &p["next"];
    assert_eq!(
        next["item"],
        json!({"source": "jf", "kind": "episode", "id": "jfe3"})
    );
    assert_eq!(next["title"], "Return");
    assert_eq!(next["label"], "S2 · E1");
    assert_eq!(next["show_title"], "Widow's Bay");
    let thumb = next["thumb"].as_str().unwrap();
    assert!(thumb.starts_with("/api/art/"), "{thumb}");
    let art = c.get(format!("{base}{thumb}")).send().await.unwrap();
    assert_eq!(art.status(), StatusCode::OK);

    // A show resolves to its first episode, whose next is S1 · E2.
    let (_, p) = get(&c, format!("{base}/api/play/jf/show/jfs1")).await;
    assert_eq!(p["item"]["id"], "jfe1");
    assert_eq!(p["next"]["item"]["id"], "jfe2");

    // Last episode: no next.
    let (_, p) = get(&c, format!("{base}/api/play/jf/episode/jfe3")).await;
    assert!(p["next"].is_null());
    assert_eq!(p["autoplay"], true);

    // Movies never autoplay.
    let (_, p) = get(&c, format!("{base}/api/play/jf/movie/jfm1")).await;
    assert_eq!(p["autoplay"], false);
    assert!(p["next"].is_null());

    // Autoplay follows the active profile's setting.
    post_json(&c, format!("{base}/api/profiles"), json!({"name": "Kids"})).await;
    post_json(
        &c,
        format!("{base}/api/profiles/1"),
        json!({"autoplay": false}),
    )
    .await;
    let (_, p1) = get(&c, format!("{base}/api/play/jf/episode/jfe2")).await;
    assert_eq!(p1["autoplay"], false);
    assert_eq!(p1["next"]["item"]["id"], "jfe3", "next is still reported");
    let (_, p2) = get(&c, format!("{base}/api/play/jf/episode/jfe2?profile=2")).await;
    assert_eq!(p2["autoplay"], true);
}

#[tokio::test]
async fn progress_finished_marks_watched_even_at_low_position() {
    let tmp = tempfile::tempdir().unwrap();
    let base = real_app(&tmp, Config::default(), None).await;
    let c = Client::new();
    let ep = |eps: &Value, id: &str| -> Value {
        eps["episodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["item"]["id"] == id)
            .cloned()
            .unwrap()
    };

    // Old client (no `finished`): plain progress.
    post_json(
        &c,
        format!("{base}/api/progress"),
        json!({"source": "jf", "kind": "episode", "id": "jfe1", "position_secs": 600.0,
               "duration_secs": 3000.0, "event": "progress"}),
    )
    .await;
    let (_, eps) = get(&c, format!("{base}/api/episodes/jf/jfs1/1")).await;
    assert_eq!(ep(&eps, "jfe1")["watched"], false);
    assert_eq!(ep(&eps, "jfe1")["resume_secs"], 600);

    // Autoplay advancing at 100 s of 3000: finished anyway.
    let (st, _) = post_json(
        &c,
        format!("{base}/api/progress?profile=1"),
        json!({"source": "jf", "kind": "episode", "id": "jfe1", "position_secs": 100.0,
               "duration_secs": 3000.0, "event": "stop", "finished": true}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (_, eps) = get(&c, format!("{base}/api/episodes/jf/jfs1/1")).await;
    assert_eq!(ep(&eps, "jfe1")["watched"], true);
    assert_eq!(ep(&eps, "jfe1")["resume_secs"], 0);

    // Even under the 30 s minimum a finished mark sticks.
    post_json(
        &c,
        format!("{base}/api/progress"),
        json!({"source": "jf", "kind": "episode", "id": "jfe2", "position_secs": 5.0,
               "duration_secs": 3000.0, "finished": true}),
    )
    .await;
    let (_, eps) = get(&c, format!("{base}/api/episodes/jf/jfs1/1")).await;
    assert_eq!(ep(&eps, "jfe2")["watched"], true);

    // Trex too.
    post_json(
        &c,
        format!("{base}/api/progress"),
        json!({"source": "trex", "kind": "movie", "id": "501", "position_secs": 120.0,
               "duration_secs": 6000.0, "finished": true}),
    )
    .await;
    assert_eq!(
        get(&c, format!("{base}/api/info/trex/movie/501")).await.1["watched"],
        true
    );
}

#[tokio::test]
async fn watched_syncs_jellyfin_only_for_the_owner_profile() {
    let posts = Arc::new(AtomicUsize::new(0));
    let deletes = Arc::new(AtomicUsize::new(0));
    let (p, d) = (posts.clone(), deletes.clone());
    let upstream = Router::new().route(
        "/UserPlayedItems/{id}",
        post(move || {
            let p = p.clone();
            async move {
                p.fetch_add(1, Ordering::SeqCst);
                StatusCode::OK
            }
        })
        .delete(move || {
            let d = d.clone();
            async move {
                d.fetch_add(1, Ordering::SeqCst);
                StatusCode::OK
            }
        }),
    );
    let up = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_base = format!("http://{}", up.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(up, upstream).await;
    });
    let cfg = Config {
        jellyfin: JellyfinConfig {
            url: up_base,
            token: "TOKEN".into(),
            user_id: "u1".into(),
            libraries: Vec::new(),
        },
        ..Default::default()
    };
    let jf = Jellyfin::new(ember_data::clients::http_client(), &cfg.jellyfin);
    assert!(jf.is_some());
    let tmp = tempfile::tempdir().unwrap();
    let base = real_app(&tmp, cfg, jf).await;
    let c = Client::new();
    post_json(&c, format!("{base}/api/profiles"), json!({"name": "Kids"})).await;
    let movie = |w: bool| json!({"source": "jf", "kind": "movie", "id": "jfm1", "watched": w});

    // Profile 2: local only.
    let (st, _) = post_json(&c, format!("{base}/api/watched?profile=2"), movie(true)).await;
    assert_eq!(st, StatusCode::OK);
    post_json(&c, format!("{base}/api/watched?profile=2"), movie(false)).await;
    post_json(&c, format!("{base}/api/watched?profile=2"), movie(true)).await;
    assert_eq!(posts.load(Ordering::SeqCst), 0);
    assert_eq!(deletes.load(Ordering::SeqCst), 0);
    assert_eq!(
        get(&c, format!("{base}/api/info/jf/movie/jfm1?profile=2"))
            .await
            .1["watched"],
        true
    );
    assert_eq!(
        get(&c, format!("{base}/api/info/jf/movie/jfm1")).await.1["watched"],
        false
    );

    // Profile 1 (implicit and explicit): local + server.
    post_json(&c, format!("{base}/api/watched"), movie(true)).await;
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    post_json(&c, format!("{base}/api/watched?profile=1"), movie(false)).await;
    assert_eq!(deletes.load(Ordering::SeqCst), 1);
    assert_eq!(
        get(&c, format!("{base}/api/info/jf/movie/jfm1")).await.1["watched"],
        false
    );

    // Trex never goes to Jellyfin.
    post_json(
        &c,
        format!("{base}/api/watched"),
        json!({"source": "trex", "kind": "movie", "id": "501", "watched": true}),
    )
    .await;
    assert_eq!(posts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn sample_mode_profiles_parity() {
    let tmp = tempfile::tempdir().unwrap();
    let base = sample_app(&tmp).await;
    let c = Client::new();

    let (_, list) = get(&c, format!("{base}/api/profiles")).await;
    assert_eq!(
        list,
        json!([
            {"id": 1, "name": "Han", "color": 0, "has_pin": false, "autoplay": true, "subtitle_lang": "en"},
            {"id": 2, "name": "Nur", "color": 1, "has_pin": false, "autoplay": true, "subtitle_lang": "tr"}
        ])
    );
    let (st, p) = post_json(
        &c,
        format!("{base}/api/profiles"),
        json!({"name": " Kids ", "color": 2}),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(
        p,
        json!({"id": 3, "name": "Kids", "color": 2, "has_pin": false, "autoplay": true, "subtitle_lang": "en"})
    );
    assert_eq!(
        post_json(&c, format!("{base}/api/profiles"), json!({"name": ""}))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let (st, p) = post_json(
        &c,
        format!("{base}/api/profiles/3"),
        json!({"name": "Kiddos", "color": 10, "subtitle_lang": "tr"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p["name"], "Kiddos");
    assert_eq!(p["color"], 2);
    assert_eq!(p["subtitle_lang"], "tr");

    // Unknown profile → 404 everywhere user state is involved.
    let (st, v) = get(&c, format!("{base}/api/home?profile=9")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(v["error"], "unknown_profile");

    // Seeded state belongs to Home only.
    let (_, home1) = get(&c, format!("{base}/api/home")).await;
    assert!(row_has(&home1, "my_list", "tx0"));
    assert!(row_has(&home1, "continue", "jf-saltburn"));
    let (_, home2) = get(&c, format!("{base}/api/home?profile=2")).await;
    assert!(row(&home2, "my_list").is_none());
    assert!(row(&home2, "continue").is_none());

    // My List and progress per profile.
    post_json(
        &c,
        format!("{base}/api/mylist?profile=2"),
        json!({"source": "jf", "kind": "movie", "id": "jf-moana"}),
    )
    .await;
    post_json(
        &c,
        format!("{base}/api/progress?profile=2"),
        json!({"source": "jf", "kind": "movie", "id": "jf-kane", "position_secs": 600.0,
               "duration_secs": 7140.0}),
    )
    .await;
    let (_, home2) = get(&c, format!("{base}/api/home?profile=2")).await;
    assert!(row_has(&home2, "my_list", "jf-moana"));
    assert!(row_has(&home2, "continue", "jf-kane"));
    let (_, home1) = get(&c, format!("{base}/api/home")).await;
    assert!(!row_has(&home1, "my_list", "jf-moana"));
    assert!(!row_has(&home1, "continue", "jf-kane"));
    assert_eq!(
        get(&c, format!("{base}/api/play/jf/movie/jf-kane?profile=2"))
            .await
            .1["resume_secs"],
        600
    );

    // PIN and delete.
    let pin = format!("{base}/api/profiles/2/pin");
    assert_eq!(
        post_json(&c, pin.clone(), json!({"pin": "1x"})).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json(&c, pin.clone(), json!({"pin": "4321"})).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        post_json(&c, pin.clone(), json!({"pin": "1111"})).await.0,
        StatusCode::FORBIDDEN
    );
    let unlock = format!("{base}/api/profiles/2/unlock");
    assert_eq!(
        post_json(&c, unlock.clone(), json!({"pin": "0000"}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post_json(&c, unlock.clone(), json!({"pin": "4321"}))
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        get(&c, format!("{base}/api/profiles")).await.1[1]["has_pin"],
        true
    );
    assert_eq!(
        delete(&c, format!("{base}/api/profiles/1")).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        delete(&c, format!("{base}/api/profiles/2")).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        get(&c, format!("{base}/api/home?profile=2")).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn sample_mode_next_episode_and_autoplay() {
    let tmp = tempfile::tempdir().unwrap();
    let base = sample_app(&tmp).await;
    let c = Client::new();

    let (_, info) = get(&c, format!("{base}/api/info/jf/show/jf-widows-bay")).await;
    assert_eq!(info["seasons"], json!([1, 2]));
    assert_eq!(info["episodes"].as_array().unwrap().len(), 3);
    let (_, s2) = get(&c, format!("{base}/api/episodes/jf/jf-widows-bay/2")).await;
    assert_eq!(s2["episodes"].as_array().unwrap().len(), 2);

    // Season rollover: S1 · E3 → S2 · E1.
    let (st, p) = get(&c, format!("{base}/api/play/jf/episode/jf-wb-s1e3")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p["autoplay"], true);
    assert_eq!(p["item"]["id"], "jf-wb-s1e3");
    assert_eq!(p["next"]["item"]["id"], "jf-wb-s2e1");
    assert_eq!(p["next"]["label"], "S2 · E1");
    assert_eq!(p["next"]["show_title"], "Widow's Bay");
    assert!(p["next"]["thumb"]
        .as_str()
        .unwrap()
        .starts_with("/api/art/"));
    let (_, last) = get(&c, format!("{base}/api/play/trex/episode/tx-show-1-s2e2")).await;
    assert!(last["next"].is_null());
    let (_, movie) = get(&c, format!("{base}/api/play/jf/movie/jf-vertigo")).await;
    assert_eq!(movie["autoplay"], false);
    assert!(movie["next"].is_null());
    assert_eq!(movie["resume_secs"], 3379);

    // Play on the show resumes the seeded in-progress episode for Home.
    let (_, show) = get(&c, format!("{base}/api/play/jf/show/jf-widows-bay")).await;
    assert_eq!(show["item"]["id"], "jf-wb-s1e2");
    assert_eq!(show["resume_secs"], 1240);

    // Autoplay advancing: finished at a low position, per profile.
    post_json(&c, format!("{base}/api/profiles"), json!({"name": "Kids"})).await;
    post_json(
        &c,
        format!("{base}/api/progress?profile=2"),
        json!({"source": "jf", "kind": "episode", "id": "jf-wb-s1e3", "position_secs": 90.0,
               "duration_secs": 3120.0, "finished": true}),
    )
    .await;
    let watched = |eps: &Value| -> bool {
        eps["episodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["item"]["id"] == "jf-wb-s1e3")
            .unwrap()["watched"]
            .as_bool()
            .unwrap()
    };
    assert!(watched(
        &get(
            &c,
            format!("{base}/api/episodes/jf/jf-widows-bay/1?profile=2")
        )
        .await
        .1
    ));
    assert!(!watched(
        &get(&c, format!("{base}/api/episodes/jf/jf-widows-bay/1"))
            .await
            .1
    ));

    post_json(
        &c,
        format!("{base}/api/profiles/2"),
        json!({"autoplay": false}),
    )
    .await;
    let (_, p2) = get(
        &c,
        format!("{base}/api/play/jf/episode/jf-wb-s1e1?profile=2"),
    )
    .await;
    assert_eq!(p2["autoplay"], false);
    assert_eq!(p2["next"]["item"]["id"], "jf-wb-s1e2");
}
