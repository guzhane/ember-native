//! The sync engine end to end against one local mock server playing Xtream, Jellyfin and
//! Trakt.

use ember_data::clients::jellyfin::PlaybackReport;
use ember_data::config::Config;
use ember_data::model::*;
use ember_data::store::Store;
use ember_data::sync::{Change, PlaybackEvent, SyncHandle, SyncOptions};
use std::time::Duration;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture(name: &str) -> ResponseTemplate {
    let body = std::fs::read(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    ResponseTemplate::new(200).set_body_raw(body, "application/json")
}

async fn xt(server: &MockServer, action: &str, extra: Option<(&str, &str)>, file: &str) {
    let mut m = Mock::given(path("/player_api.php")).and(query_param("action", action));
    if let Some((k, v)) = extra {
        m = m.and(query_param(k, v));
    }
    m.respond_with(fixture(file)).mount(server).await;
}

async fn mock_all(server: &MockServer) {
    xt(
        server,
        "get_vod_categories",
        None,
        "xtream_vod_categories.json",
    )
    .await;
    xt(
        server,
        "get_vod_streams",
        Some(("category_id", "1")),
        "xtream_vod_streams_1.json",
    )
    .await;
    xt(
        server,
        "get_vod_streams",
        Some(("category_id", "2")),
        "xtream_vod_streams_2.json",
    )
    .await;
    xt(
        server,
        "get_series_categories",
        None,
        "xtream_series_categories.json",
    )
    .await;
    xt(
        server,
        "get_series",
        Some(("category_id", "50")),
        "xtream_series_50.json",
    )
    .await;
    xt(
        server,
        "get_live_categories",
        None,
        "xtream_live_categories.json",
    )
    .await;
    xt(server, "get_live_streams", None, "xtream_live_streams.json").await;
    xt(
        server,
        "get_vod_info",
        Some(("vod_id", "101")),
        "xtream_vod_info_101.json",
    )
    .await;
    xt(
        server,
        "get_series_info",
        Some(("series_id", "301")),
        "xtream_series_info_301.json",
    )
    .await;
    Mock::given(path("/Users/u1/Items"))
        .and(query_param("IncludeItemTypes", "Movie"))
        .respond_with(fixture("jellyfin_movies.json"))
        .mount(server)
        .await;
    Mock::given(path("/Users/u1/Items"))
        .and(query_param("IncludeItemTypes", "Series"))
        .respond_with(fixture("jellyfin_series.json"))
        .mount(server)
        .await;
    Mock::given(path("/Users/u1/Items"))
        .and(query_param("IncludeItemTypes", "Episode"))
        .respond_with(fixture("jellyfin_episodes.json"))
        .mount(server)
        .await;
    Mock::given(path("/Users/u1/Items/Resume"))
        .respond_with(fixture("jellyfin_resume.json"))
        .mount(server)
        .await;
    Mock::given(path("/Shows/NextUp"))
        .respond_with(fixture("jellyfin_nextup.json"))
        .mount(server)
        .await;
    Mock::given(path("/Shows/js1/Episodes"))
        .respond_with(fixture("jellyfin_episodes.json"))
        .mount(server)
        .await;
    Mock::given(path("/System/Info/Public"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"ProductName": "Jellyfin Server", "Version": "10.11.11"}),
        ))
        .mount(server)
        .await;
    Mock::given(path("/movies/watched/weekly"))
        .respond_with(fixture("trakt_weekly_movies.json"))
        .mount(server)
        .await;
    Mock::given(path("/shows/watched/weekly"))
        .respond_with(fixture("trakt_weekly_shows.json"))
        .mount(server)
        .await;
}

fn config(server: &MockServer, dir: &std::path::Path) -> Config {
    let mut c = Config::parse(&format!(
        r#"
[jellyfin]
url = "{u}"
token = "jf-token"
user_id = "u1"
[xtream]
base_url = "{u}"
username = "user"
password = "pass"
lang_prefix = "EN"
[trakt]
client_id = "cid"
api_url = "{u}"
token_path = "{d}/trakt_token.json"
[live]
favourites = ["Sky Sports F1", "BBC News"]
[paths]
db = "{d}/ember.db"
art_dir = "{d}/art"
"#,
        u = server.uri(),
        d = dir.display()
    ))
    .unwrap();
    c.warnings.clear();
    c
}

async fn wait_for(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Change>,
    mut done: impl FnMut(&Change) -> bool,
) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(c) = rx.recv().await {
            if done(&c) {
                return;
            }
        }
        panic!("sync thread ended");
    })
    .await
    .expect("sync timed out");
}

#[tokio::test]
async fn full_sync_fills_every_screen() {
    let server = MockServer::start().await;
    mock_all(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(&server, dir.path());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let opts = SyncOptions {
        art: false,
        provider_pause: Duration::ZERO,
        ..Default::default()
    };
    let handle = SyncHandle::start_with(cfg, opts, move |c| {
        let _ = tx.send(c);
    })
    .unwrap();
    // First start: no previous full sync, so one runs right away.
    let status = || handle.status();
    wait_for(&mut rx, |c| {
        *c == Change::Status && status().last_full.is_some() && !status().running
    })
    .await;
    assert!(
        handle.status().problems.is_empty(),
        "{:?}",
        handle.status().problems
    );
    assert_eq!(
        handle.status().jellyfin_version.as_deref(),
        Some("10.11.11")
    );

    let mut store = Store::open(&dir.path().join("ember.db")).unwrap();
    assert_eq!(store.trex_counts().unwrap(), (4, 1));
    assert!(store.last_sync().unwrap().is_some());
    // Live TV: groups, favourites by name.
    assert_eq!(store.live_groups().unwrap().len(), 2);
    let fav: Vec<_> = store
        .live_favourites()
        .unwrap()
        .into_iter()
        .map(|c| c.stream_id)
        .collect();
    assert_eq!(fav, vec![9001, 9003]);
    // Jellyfin walls.
    assert_eq!(
        store
            .jellyfin_wall(ProfileId::DEFAULT, Kind::Movie, WallSort::Title)
            .unwrap()
            .len(),
        2
    );
    // Home: Spotlight from Trakt weekly matched to Jellyfin first, else Trex.
    let home = store.home(ProfileId::DEFAULT).unwrap();
    let spot: Vec<_> = home.spotlight.iter().map(|s| s.item.clone()).collect();
    assert!(spot.contains(&ItemRef::jf(Kind::Movie, "jm1")), "{spot:?}");
    assert!(
        spot.contains(&ItemRef::trex(Kind::Movie, "101")),
        "{spot:?}"
    );
    assert!(spot.contains(&ItemRef::trex(Kind::Show, "301")), "{spot:?}");
    assert!(
        !spot.contains(&ItemRef::jf(Kind::Movie, "jm2")),
        "watched titles never spotlighted"
    );
    let matrix = home.spotlight.iter().find(|s| s.item.id == "101").unwrap();
    assert_eq!(matrix.fileinfo, "1080p · Dolby Digital 5.1");
    assert_eq!(
        matrix.backdrop,
        "https://image.tmdb.org/t/p/w1280/matrixbd.jpg"
    );
    // Continue Watching is Ember's own history (Jellyfin's Resume / Next Up are not read):
    // empty after the first sync, then a finished episode leads to the next one.
    assert!(home.rows.iter().all(|r| r.id != "continue"));
    store
        .mark_watched(ProfileId::DEFAULT, &ItemRef::jf(Kind::Episode, "je1"), true)
        .unwrap();
    store
        .record_progress(
            ProfileId::DEFAULT,
            &ItemRef::jf(Kind::Movie, "jm1"),
            1200,
            6960,
        )
        .unwrap();
    let home = store.home(ProfileId::DEFAULT).unwrap();
    let cw = &home.rows.iter().find(|r| r.id == "continue").unwrap().items;
    let got: Vec<_> = cw
        .iter()
        .map(|c| (c.title.as_str(), c.sub.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![("Severance", "S1 · E2"), ("Arrival", "1h 36m left")]
    );
    // Trex browse falls back to the newest titles (too few trending matches for a whole row).
    assert!(!store
        .trex_browse(ProfileId::DEFAULT, Kind::Movie)
        .unwrap()
        .is_empty());

    // Info → stale details → fetch → Change::Details.
    let item = ItemRef::trex(Kind::Show, "301");
    handle.fetch_details(item.clone());
    wait_for(&mut rx, |c| *c == Change::Details(item.clone())).await;
    assert_eq!(
        store
            .details(ProfileId::DEFAULT, &item)
            .unwrap()
            .unwrap()
            .seasons,
        vec![1]
    );

    // Playback stop → Continue Watching refresh → Change::Home.
    let r = PlaybackReport {
        item_id: "jm1".into(),
        position_secs: 30.0,
        paused: false,
        play_session_id: "x".into(),
    };
    Mock::given(method("POST"))
        .and(path("/Sessions/Playing/Stopped"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    handle.playback(PlaybackEvent::Stopped, r);
    wait_for(&mut rx, |c| *c == Change::Home).await;
    handle.shutdown();
}

#[tokio::test]
async fn failed_full_sync_is_not_stamped() {
    let server = MockServer::start().await;
    Mock::given(path("/player_api.php"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(&server, dir.path());
    cfg.jellyfin = Default::default();
    cfg.trakt = Default::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let opts = SyncOptions {
        art: false,
        provider_pause: Duration::ZERO,
        ..Default::default()
    };
    let handle = SyncHandle::start_with(cfg, opts, move |c| {
        let _ = tx.send(c);
    })
    .unwrap();
    let status = || handle.status();
    wait_for(&mut rx, |c| {
        *c == Change::Status && !status().running && !status().problems.is_empty()
    })
    .await;
    let st = handle.status();
    assert!(
        st.last_full.is_none(),
        "a failed sync must not count as done"
    );
    assert!(
        st.problems.iter().any(|p| p.contains("trex")),
        "{:?}",
        st.problems
    );
    assert!(
        st.problems
            .iter()
            .all(|p| !p.contains("pass") && !p.contains("user=")),
        "{:?}",
        st.problems
    );
    let store = Store::open(&dir.path().join("ember.db")).unwrap();
    assert!(store.last_sync().unwrap().is_none());
    handle.shutdown();
}

#[tokio::test]
async fn curated_live_groups_replace_the_provider_grid() {
    let server = MockServer::start().await;
    mock_all(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(&server, dir.path());
    cfg.live.groups = vec![
        ember_data::config::LiveGroupConfig {
            category: "UK | News".into(),
            label: "Haber".into(),
        },
        ember_data::config::LiveGroupConfig {
            category: "10".into(),
            label: "Spor".into(),
        },
    ];
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let opts = SyncOptions {
        art: false,
        provider_pause: Duration::ZERO,
        ..Default::default()
    };
    let handle = SyncHandle::start_with(cfg, opts, move |c| {
        let _ = tx.send(c);
    })
    .unwrap();
    wait_for(&mut rx, |c| *c == Change::Live).await;
    let store = Store::open(&dir.path().join("ember.db")).unwrap();
    let groups: Vec<_> = store
        .live_groups()
        .unwrap()
        .into_iter()
        .map(|g| (g.name, g.count))
        .collect();
    assert_eq!(
        groups,
        vec![("Haber".to_string(), 1), ("Spor".to_string(), 2)]
    );
    let names: Vec<_> = store
        .live_channels("10")
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(
        names,
        vec!["Sky Sports F1 HD", "Sky Sports F1 SD"],
        "country tag dropped"
    );
    let fav: Vec<_> = store
        .live_favourites()
        .unwrap()
        .into_iter()
        .map(|c| c.stream_id)
        .collect();
    assert_eq!(fav, vec![9001, 9003], "favourites still resolve");
    handle.shutdown();
}

/// A Jellyfin server that accepts connections but never answers must not hold up Shutdown
/// (review F10): the startup probe races the request channel.
#[test]
fn shutdown_is_not_blocked_by_a_silent_jellyfin() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // Accept and hold connections without ever replying.
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for s in listener.incoming().flatten() {
            held.push(s);
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::parse(&format!(
        r#"
[jellyfin]
url = "http://127.0.0.1:{port}"
token = "jf-token"
user_id = "u1"
[paths]
db = "{d}/ember.db"
art_dir = "{d}/art"
"#,
        d = dir.path().display()
    ))
    .unwrap();
    cfg.warnings.clear();
    let handle = SyncHandle::start_with(
        cfg,
        SyncOptions {
            art: false,
            ..Default::default()
        },
        |_| {},
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(300)); // the probe is now waiting
    let t0 = std::time::Instant::now();
    handle.shutdown();
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
}
