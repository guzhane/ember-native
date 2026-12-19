//! `[jellyfin] libraries`: only the allowed libraries (user views) are synced, everywhere,
//! and items stored from other libraries are purged. Client-side only: GET requests.

use ember_data::config::Config;
use ember_data::model::*;
use ember_data::store::write::JellyfinItemRow;
use ember_data::store::Store;
use ember_data::sync::{Change, SyncHandle, SyncOptions};
use serde_json::json;
use std::time::Duration;
use wiremock::matchers::{path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture(name: &str) -> ResponseTemplate {
    let body = std::fs::read(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    ResponseTemplate::new(200).set_body_raw(body, "application/json")
}

fn empty() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"Items": [], "TotalRecordCount": 0}))
}

async fn mock(server: &MockServer) {
    Mock::given(path("/System/Info/Public"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"ProductName": "Jellyfin Server", "Version": "10.11.11"})),
        )
        .mount(server)
        .await;
    Mock::given(path("/UserViews"))
        .and(query_param("userId", "u1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items": [
            {"Name": "Filmler", "Id": "vtr", "CollectionType": "movies"},
            {"Name": "Movies", "Id": "vmov", "CollectionType": "movies"},
            {"Name": "Shows", "Id": "vshow", "CollectionType": "tvshows"}
        ]})))
        .mount(server)
        .await;
    for (parent, kind, file) in [
        ("vmov", "Movie", "jellyfin_movies.json"),
        ("vshow", "Series", "jellyfin_series.json"),
        ("vshow", "Episode", "jellyfin_episodes.json"),
    ] {
        Mock::given(path("/Items"))
            .and(query_param("ParentId", parent))
            .and(query_param("IncludeItemTypes", kind))
            .respond_with(fixture(file))
            .with_priority(1)
            .mount(server)
            .await;
    }
    Mock::given(path("/UserItems/Resume"))
        .and(query_param("ParentId", "vmov"))
        .respond_with(fixture("jellyfin_resume.json"))
        .with_priority(1)
        .mount(server)
        .await;
    Mock::given(path("/Shows/NextUp"))
        .and(query_param("ParentId", "vshow"))
        .respond_with(fixture("jellyfin_nextup.json"))
        .with_priority(1)
        .mount(server)
        .await;
    // The dropped library is never asked for.
    Mock::given(query_param("ParentId", "vtr"))
        .respond_with(empty())
        .expect(0)
        .with_priority(1)
        .mount(server)
        .await;
    // Anything else in the allowed libraries is empty; no unscoped library request either.
    for p in ["/Items", "/UserItems/Resume", "/Shows/NextUp"] {
        Mock::given(path(p))
            .and(query_param("ParentId", "vmov"))
            .respond_with(empty())
            .with_priority(5)
            .mount(server)
            .await;
        Mock::given(path(p))
            .and(query_param("ParentId", "vshow"))
            .respond_with(empty())
            .with_priority(5)
            .mount(server)
            .await;
    }
}

#[tokio::test]
async fn only_allowed_libraries_are_synced_and_the_rest_purged() {
    let server = MockServer::start().await;
    mock(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::parse(&format!(
        "[jellyfin]\nurl = \"{u}\"\ntoken = \"t\"\nuser_id = \"u1\"\nlibraries = [\"movies\", \" Shows \"]\n[paths]\ndb = \"{d}/ember.db\"\nart_dir = \"{d}/art\"\n",
        u = server.uri(),
        d = dir.path().display()
    ))
    .unwrap();
    cfg.warnings.clear();
    // A Turkish-metadata copy stored by an earlier, unfiltered sync.
    {
        let mut s = Store::open(&cfg.db_path()).unwrap();
        s.upsert_jellyfin(
            &[JellyfinItemRow {
                id: "tr1".into(),
                kind: "movie".into(),
                title: "Geliş".into(),
                sort_name: "gelis".into(),
                ..Default::default()
            }],
            &[],
        )
        .unwrap();
        s.set_meta("last_full_sync", &ember_data::store::now().to_string())
            .unwrap();
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let opts = SyncOptions {
        art: false,
        provider_pause: Duration::ZERO,
        ..Default::default()
    };
    // The last full sync is fresh, but the allow-list is new: a library sync runs anyway.
    let sync = SyncHandle::start_with(cfg.clone(), opts, move |c| {
        let _ = tx.send(c);
    })
    .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        let mut seen_running = false;
        loop {
            if rx.recv().await == Some(Change::Status) {
                let running = sync.status().running;
                seen_running |= running;
                if seen_running && !running {
                    break;
                }
            }
        }
    })
    .await
    .expect("library sync");
    let mut s = Store::open(&cfg.db_path()).unwrap();
    let movies: Vec<String> = s
        .jellyfin_wall(ProfileId::DEFAULT, Kind::Movie, WallSort::Title)
        .unwrap()
        .into_iter()
        .map(|c| c.item.id)
        .collect();
    assert_eq!(movies, ["jm1", "jm2"]);
    assert_eq!(
        s.jellyfin_wall(ProfileId::DEFAULT, Kind::Show, WallSort::Title)
            .unwrap()
            .len(),
        1
    );
    // Continue Watching is Ember's own history: a record of an item from a dropped library
    // is left out.
    for id in ["jm1", "tr1"] {
        s.record_progress(ProfileId::DEFAULT, &ItemRef::jf(Kind::Movie, id), 600, 6000)
            .unwrap();
    }
    let cw: Vec<String> = s
        .continue_watching(ProfileId::DEFAULT)
        .unwrap()
        .into_iter()
        .map(|c| c.item.id)
        .collect();
    assert!(cw.contains(&"jm1".to_string()), "{cw:?}");
    assert!(!cw.contains(&"tr1".to_string()));
    assert!(s
        .details(
            ProfileId::DEFAULT,
            &ItemRef::new(Source::Jellyfin, Kind::Movie, "tr1")
        )
        .unwrap()
        .is_none());
    drop(sync);
    server.verify().await;
    let posted = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.method != wiremock::http::Method::GET)
        .count();
    assert_eq!(posted, 0, "only GET requests");
}
