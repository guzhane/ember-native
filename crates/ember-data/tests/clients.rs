//! Client tests against hand-authored JSON fixtures (shaped after the real APIs; no
//! credentials exist to record live responses) served by a local wiremock server.

use ember_data::catalogue::{live_from, sanity_check, CatalogueBuilder};
use ember_data::clients::jellyfin::{Jellyfin, PlaybackReport, Routes};
use ember_data::clients::mdblist::{LookupIds, Mdblist};
use ember_data::clients::trakt::{load_token, save_token, Trakt, TraktToken};
use ember_data::clients::xtream::{StreamKind, Xtream};
use ember_data::clients::{http_client, ClientError};
use ember_data::config::{JellyfinConfig, TraktConfig, XtreamConfig};
use ember_data::model::*;
use ember_data::store::Store;
use std::time::Duration;
use wiremock::matchers::{body_partial_json, header, header_regex, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture(name: &str) -> ResponseTemplate {
    let body = std::fs::read(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    ResponseTemplate::new(200).set_body_raw(body, "application/json")
}

const USER: &str = "trex-user";
const PASS: &str = "s3cret-pass";

fn xtream(server: &MockServer) -> Xtream {
    let cfg = XtreamConfig {
        base_url: server.uri(),
        username: USER.into(),
        password: PASS.into(),
        ..Default::default()
    };
    let mut x = Xtream::new(http_client(), &cfg).unwrap();
    x.retry_backoff = Duration::from_millis(5);
    x
}

async fn mock_action(server: &MockServer, action: &str, extra: Option<(&str, &str)>, file: &str) {
    let mut m = Mock::given(method("GET"))
        .and(path("/player_api.php"))
        .and(query_param("username", USER))
        .and(query_param("password", PASS))
        .and(query_param("action", action));
    if let Some((k, v)) = extra {
        m = m.and(query_param(k, v));
    }
    m.respond_with(fixture(file)).mount(server).await;
}

// ------------------------------------------------------------------ Xtream

#[tokio::test]
async fn xtream_catalogue_end_to_end() {
    let server = MockServer::start().await;
    mock_action(
        &server,
        "get_vod_categories",
        None,
        "xtream_vod_categories.json",
    )
    .await;
    mock_action(
        &server,
        "get_vod_streams",
        Some(("category_id", "1")),
        "xtream_vod_streams_1.json",
    )
    .await;
    mock_action(
        &server,
        "get_vod_streams",
        Some(("category_id", "2")),
        "xtream_vod_streams_2.json",
    )
    .await;
    mock_action(
        &server,
        "get_series_categories",
        None,
        "xtream_series_categories.json",
    )
    .await;
    mock_action(
        &server,
        "get_series",
        Some(("category_id", "50")),
        "xtream_series_50.json",
    )
    .await;
    let x = xtream(&server);

    let mut b = CatalogueBuilder::new("EN", &[]);
    for c in b.wanted(&x.vod_categories().await.unwrap()) {
        let rows = x.vod_streams(Some(&c.id)).await.ok();
        b.add_movies(&c, rows.as_ref());
    }
    for c in b.wanted(&x.series_categories().await.unwrap()) {
        let rows = x.series(Some(&c.id)).await.ok();
        b.add_series(&c, rows.as_ref());
    }
    let (cat, failed) = b.finish();
    assert_eq!(failed, 0);
    assert_eq!(
        (cat.movies.len(), cat.series.len(), cat.categories.len()),
        (4, 1, 3),
        "FR category skipped"
    );
    sanity_check(&cat, failed, (0, 0), 0, 0).unwrap();

    let mut store = Store::open_in_memory().unwrap();
    store.replace_trex_catalogue(&cat).unwrap();
    let mut q = TrexQuery::new(Kind::Movie);
    q.text = "matrix".into();
    let p = store.trex_search(&q).unwrap();
    assert_eq!(p.total, 1, "4K copy deduped");
    assert_eq!(p.items[0].item.id, "101");
    assert_eq!(
        p.items[0].image,
        "https://image.tmdb.org/t/p/w185/matrix.jpg"
    );
    assert_eq!(
        store
            .trex_categories(Kind::Movie)
            .unwrap()
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        vec!["4K Movies", "Action"]
    );
}

#[tokio::test]
async fn xtream_details_are_cached_for_seven_days() {
    let server = MockServer::start().await;
    Mock::given(query_param("action", "get_vod_info"))
        .and(query_param("vod_id", "101"))
        .respond_with(fixture("xtream_vod_info_101.json"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(query_param("action", "get_series_info"))
        .and(query_param("series_id", "301"))
        .respond_with(fixture("xtream_series_info_301.json"))
        .expect(1)
        .mount(&server)
        .await;
    let x = xtream(&server);
    let mut store = Store::open_in_memory().unwrap();
    let info = x.vod_info_cached(&mut store, "101").await.unwrap();
    assert_eq!(info["tmdb_id"], "603");
    x.vod_info_cached(&mut store, "101").await.unwrap(); // cache hit: still one request
    x.series_info_cached(&mut store, "301").await.unwrap();
    x.series_info_cached(&mut store, "301").await.unwrap();
    // The episodes landed in the store.
    let eps = store
        .episodes(&ItemRef::trex(Kind::Show, "301"), 1)
        .unwrap();
    assert_eq!(eps.len(), 2);
    assert_eq!(
        (eps[0].title.as_str(), eps[0].fileinfo.as_str()),
        ("Secrets", "1080p · Dolby Digital+ 5.1")
    );
}

#[tokio::test]
async fn xtream_retries_5xx_and_masks_errors() {
    let server = MockServer::start().await;
    Mock::given(query_param("action", "get_live_categories"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(query_param("action", "get_live_categories"))
        .respond_with(fixture("xtream_live_categories.json"))
        .mount(&server)
        .await;
    Mock::given(query_param("action", "get_live_streams"))
        .respond_with(fixture("xtream_live_streams.json"))
        .mount(&server)
        .await;
    Mock::given(query_param("action", "get_vod_categories"))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(&server)
        .await;
    let x = xtream(&server);
    let cats = x.live_categories().await.unwrap();
    let streams = x.live_streams(None).await.unwrap();
    let (groups, chans) = live_from(&cats, &streams);
    assert_eq!(groups.len(), 2, "empty group dropped");
    assert_eq!(chans.len(), 3);

    // 4xx: no retry (expect(1) above), and nothing secret in the message.
    let e = x.vod_categories().await.unwrap_err();
    assert_eq!(e.status(), Some(401));
    // Unreachable host: the error must not echo the URL with its credentials.
    let cfg = XtreamConfig {
        base_url: "http://127.0.0.1:9".into(),
        username: USER.into(),
        password: PASS.into(),
        ..Default::default()
    };
    let mut dead = Xtream::new(http_client(), &cfg).unwrap();
    dead.retry_backoff = Duration::from_millis(1);
    let e = dead.vod_categories().await.unwrap_err();
    assert!(matches!(e, ClientError::Network { .. }));
    let msg = format!("{e} {e:?}");
    assert!(!msg.contains(PASS) && !msg.contains(USER), "{msg}");
    let url = dead.stream_url(StreamKind::Live, "9001", "");
    assert!(url.contains(PASS));
    assert!(!ember_data::mask::mask_url(&url).contains(PASS));
}

#[tokio::test]
async fn xtream_details_stop_asking_a_dead_provider() {
    let server = MockServer::start().await;
    // 2 calls x 3 attempts, then the streak cut-off: no more requests.
    Mock::given(query_param("action", "get_vod_info"))
        .respond_with(ResponseTemplate::new(503))
        .expect(6)
        .mount(&server)
        .await;
    let x = xtream(&server);
    let mut store = Store::open_in_memory().unwrap();
    for id in ["1", "2", "3", "4"] {
        assert!(x.vod_info_cached(&mut store, id).await.is_err());
    }
    x.reset_failures();
    Mock::given(query_param("action", "get_vod_info"))
        .respond_with(fixture("xtream_vod_info_101.json"))
        .with_priority(1)
        .mount(&server)
        .await;
    assert!(x.vod_info_cached(&mut store, "101").await.is_ok());
}

// ------------------------------------------------------------------ Jellyfin

const TOKEN: &str = "jf-token-abc";

fn jellyfin(server: &MockServer) -> Jellyfin {
    Jellyfin::new(
        http_client(),
        &JellyfinConfig {
            url: server.uri(),
            token: TOKEN.into(),
            user_id: "u1".into(),
            ..Default::default()
        },
    )
    .unwrap()
}

#[tokio::test]
async fn jellyfin_library_rows() {
    let server = MockServer::start().await;
    let auth = header_regex(
        "Authorization",
        &format!(r#"^MediaBrowser .*Token="{TOKEN}""#),
    );
    Mock::given(method("GET"))
        .and(path("/Users/u1/Items"))
        .and(query_param("IncludeItemTypes", "Movie"))
        .and(auth)
        .respond_with(fixture("jellyfin_movies.json"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/Users/u1/Items"))
        .and(query_param("IncludeItemTypes", "Series"))
        .respond_with(fixture("jellyfin_series.json"))
        .mount(&server)
        .await;
    Mock::given(path("/Users/u1/Items"))
        .and(query_param("IncludeItemTypes", "Episode"))
        .respond_with(fixture("jellyfin_episodes.json"))
        .mount(&server)
        .await;
    let jf = jellyfin(&server);
    let movies = jf.items("Movie").await.unwrap();
    let a = &movies[0];
    assert_eq!(
        (
            a.id.as_str(),
            a.kind.as_str(),
            a.year,
            a.runtime_secs,
            a.position_secs
        ),
        ("jm1", "movie", Some(2016), 6960, 1200)
    );
    assert_eq!(a.fileinfo, "4K · HDR10 · Dolby TrueHD 7.1");
    assert_eq!(a.last_played, 1_717_272_000);
    assert_eq!(a.imdb.as_deref(), Some("tt2543164"));
    assert!(a.poster.contains("/Items/jm1/Images/Primary?tag=p1") && !a.poster.contains(TOKEN));
    let people: serde_json::Value = serde_json::from_str(&a.people).unwrap();
    assert_eq!(people.as_array().unwrap().len(), 2, "producer dropped");
    assert_eq!(people[1]["role"], "Director");
    assert!(movies[1].played && movies[1].backdrop.is_empty());

    let shows = jf.items("Series").await.unwrap();
    let eps = jf.all_episodes().await.unwrap();
    assert_eq!(
        eps[1].thumb,
        format!(
            "{}/Items/js1/Images/Backdrop?tag=sb&maxHeight=360&quality=90",
            server.uri()
        )
    );

    let mut store = Store::open_in_memory().unwrap();
    store
        .replace_jellyfin_library(&[movies, shows].concat(), &eps)
        .unwrap();
    let d = store
        .details(&ItemRef::jf(Kind::Show, "js1"))
        .unwrap()
        .unwrap();
    assert_eq!(d.play_label, "Resume S1 · E2");
    assert_eq!(d.cast[0].role, "Created by");
    let wall = store.jellyfin_wall(Kind::Movie, WallSort::Title).unwrap();
    assert_eq!(
        wall.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(),
        vec!["Arrival", "Heat"]
    );
}

#[tokio::test]
async fn jellyfin_continue_watching_sources() {
    let server = MockServer::start().await;
    Mock::given(path("/Shows/NextUp"))
        .and(query_param("userId", "u1"))
        .respond_with(fixture("jellyfin_nextup.json"))
        .mount(&server)
        .await;
    Mock::given(path("/Users/u1/Items/Resume"))
        .respond_with(fixture("jellyfin_resume.json"))
        .mount(&server)
        .await;
    let jf = jellyfin(&server);
    let next = jf.next_up(20).await.unwrap();
    let (movies, eps) = jf.resume().await.unwrap();
    assert_eq!((next.len(), movies.len(), eps.len()), (1, 1, 1));
    assert_eq!(
        (eps[0].season, eps[0].episode, eps[0].position_secs),
        (1, 2, 600)
    );
}

#[tokio::test]
async fn jellyfin_played_and_playback_reports() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/Users/u1/PlayedItems/jm1"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/Users/u1/PlayedItems/jm1"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    for p in [
        "/Sessions/Playing",
        "/Sessions/Playing/Progress",
        "/Sessions/Playing/Stopped",
    ] {
        Mock::given(method("POST"))
            .and(path(p))
            .and(header_regex("Authorization", TOKEN))
            .and(body_partial_json(serde_json::json!({"ItemId": "jm1", "PositionTicks": 12_345_000_000i64, "PlaySessionId": "ps1"})))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
    }
    let jf = jellyfin(&server);
    jf.set_played("jm1", true).await.unwrap();
    jf.set_played("jm1", false).await.unwrap();
    let r = PlaybackReport {
        item_id: "jm1".into(),
        position_secs: 1234.5,
        paused: false,
        play_session_id: "ps1".into(),
    };
    jf.report_start(&r).await.unwrap();
    jf.report_progress(&r).await.unwrap();
    jf.report_stopped(&r).await.unwrap();
    assert_eq!(
        jf.stream_url("jm1"),
        format!("{}/Videos/jm1/stream?static=true", server.uri())
    );
    assert!(jf.auth_header().contains(TOKEN));
}

#[tokio::test]
async fn jellyfin_resolve_checks_the_server() {
    let server = MockServer::start().await;
    Mock::given(path("/System/Info/Public"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"ProductName": "Jellyfin Server", "Version": "10.11.11", "Id": "x"}),
        ))
        .mount(&server)
        .await;
    let mut jf = jellyfin(&server);
    assert_eq!(jf.resolve().await.unwrap(), "10.11.11");
    // Something else on the configured URL (the owner's port 80 serves another web app).
    let other = MockServer::start().await;
    Mock::given(path("/System/Info/Public"))
        .respond_with(ResponseTemplate::new(404).set_body_string("<html>"))
        .mount(&other)
        .await;
    let mut jf = jellyfin(&other);
    assert_eq!(jf.resolve().await.unwrap_err().status(), Some(404));
    assert_eq!(
        jf.base(),
        other.uri(),
        "a failed check keeps the configured base"
    );
}

#[tokio::test]
async fn jellyfin_modern_routes_are_used_first() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/Items"))
        .and(query_param("userId", "u1"))
        .and(query_param("IncludeItemTypes", "Movie"))
        .respond_with(fixture("jellyfin_movies.json"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/UserItems/Resume"))
        .and(query_param("userId", "u1"))
        .respond_with(fixture("jellyfin_resume.json"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/Shows/NextUp"))
        .and(query_param("userId", "u1"))
        .respond_with(fixture("jellyfin_nextup.json"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/UserPlayedItems/jm1"))
        .and(query_param("userId", "u1"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/UserPlayedItems/jm1"))
        .and(query_param("userId", "u1"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    // Legacy routes must never be touched on a 10.9+ server.
    Mock::given(wiremock::matchers::path_regex("^/Users/"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    let jf = jellyfin(&server);
    assert_eq!(jf.routes(), Routes::Unknown);
    assert_eq!(jf.items("Movie").await.unwrap().len(), 2);
    assert_eq!(jf.routes(), Routes::Modern);
    let (movies, eps) = jf.resume().await.unwrap();
    assert_eq!((movies.len(), eps.len()), (1, 1));
    assert_eq!(jf.next_up(20).await.unwrap().len(), 1);
    jf.set_played("jm1", true).await.unwrap();
    jf.set_played("jm1", false).await.unwrap();
    // Once modern routes are confirmed, a 404 is a real "not found": no legacy retry.
    let e = jf.set_played("gone", true).await.unwrap_err();
    assert_eq!(e.status(), Some(404));
}

#[tokio::test]
async fn jellyfin_falls_back_to_legacy_routes_and_remembers() {
    let server = MockServer::start().await;
    // An older server: the 10.9 routes 404 (asked once only), the /Users/{id}/… ones work.
    Mock::given(path("/Items"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/UserItems/Resume"))
        .respond_with(ResponseTemplate::new(404))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(path("/UserPlayedItems/jm1"))
        .respond_with(ResponseTemplate::new(404))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(path("/Users/u1/Items"))
        .and(query_param("IncludeItemTypes", "Movie"))
        .respond_with(fixture("jellyfin_movies.json"))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(path("/Users/u1/Items/Resume"))
        .respond_with(fixture("jellyfin_resume.json"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/Users/u1/PlayedItems/jm1"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    let jf = jellyfin(&server);
    assert_eq!(jf.items("Movie").await.unwrap().len(), 2);
    assert_eq!(jf.routes(), Routes::Legacy);
    // Clones share the decision (the sync engine clones clients).
    let jf2 = jf.clone();
    assert_eq!(jf2.items("Movie").await.unwrap().len(), 2);
    assert_eq!(jf2.resume().await.unwrap().0.len(), 1);
    jf2.set_played("jm1", true).await.unwrap();
}

// ------------------------------------------------------------------ Trakt

fn trakt(server: &MockServer, dir: &std::path::Path) -> Trakt {
    let cfg = TraktConfig {
        client_id: "cid".into(),
        ..Default::default()
    };
    Trakt::with_base(
        http_client(),
        &cfg,
        dir.join("trakt_token.json"),
        &server.uri(),
    )
    .unwrap()
}

fn write_token(dir: &std::path::Path, expires_in_from_now: i64) {
    let now = ember_data::store::now();
    let mut t = TraktToken {
        access_token: "old-access".into(),
        refresh_token: "old-refresh".into(),
        expires_in: expires_in_from_now,
        created_at: now,
        expires_at: 0,
    };
    save_token(&dir.join("trakt_token.json"), &mut t).unwrap();
}

#[tokio::test]
async fn trakt_public_lists() {
    let server = MockServer::start().await;
    Mock::given(path("/movies/watched/weekly"))
        .and(header("trakt-api-key", "cid"))
        .and(header("trakt-api-version", "2"))
        .respond_with(fixture("trakt_weekly_movies.json"))
        .mount(&server)
        .await;
    Mock::given(path("/movies/16662/related"))
        .respond_with(fixture("trakt_related_inception.json"))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let t = trakt(&server, dir.path());
    let w = t.weekly(Kind::Movie, 60).await.unwrap();
    assert_eq!(w.len(), 4);
    assert_eq!(
        (w[0].title.as_str(), w[0].ids.tmdb),
        ("Arrival", Some(329865))
    );
    let rel = t.related(Kind::Movie, "16662", 40).await.unwrap();
    assert_eq!(rel[0].ids.imdb.as_deref(), Some("tt0133093"));
    assert!(!t.authed().await);
}

#[tokio::test]
async fn trakt_account_calls_use_a_fresh_token() {
    let server = MockServer::start().await;
    Mock::given(path("/sync/history"))
        .and(header("Authorization", "Bearer old-access"))
        .respond_with(fixture("trakt_history.json"))
        .mount(&server)
        .await;
    Mock::given(path("/sync/watched/movies"))
        .respond_with(fixture("trakt_watched_movies.json"))
        .mount(&server)
        .await;
    Mock::given(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    write_token(dir.path(), 30 * 86400);
    let t = trakt(&server, dir.path());
    let h = t.history(40).await.unwrap();
    assert_eq!(h.len(), 2);
    assert_eq!(
        (h[0].kind, h[0].title.title.as_str(), h[0].watched_at),
        (Kind::Movie, "Inception", 1_719_864_000)
    );
    assert_eq!(
        (h[1].kind, h[1].title.title.as_str()),
        (Kind::Show, "Severance")
    );
    let w = t.watched(Kind::Movie).await.unwrap();
    assert!(w.contains("imdb:tt1375666") && w.contains("tmdb:949"));
}

#[tokio::test]
async fn trakt_refresh_is_single_flight_and_saved_first() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_partial_json(serde_json::json!({"refresh_token": "old-refresh", "grant_type": "refresh_token", "client_id": "cid"})))
        .respond_with(fixture("trakt_token_refreshed.json").set_delay(Duration::from_millis(100)))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/sync/history"))
        .and(header("Authorization", "Bearer new-access"))
        .respond_with(fixture("trakt_history.json"))
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    write_token(dir.path(), 3600); // inside the 2-day refresh window
    let t = trakt(&server, dir.path());
    // Two concurrent callers: exactly one refresh request, both use the new token.
    let (a, b) = tokio::join!(t.history(10), t.history(10));
    a.unwrap();
    b.unwrap();
    let saved = load_token(&dir.path().join("trakt_token.json")).unwrap();
    assert_eq!(
        (saved.access_token.as_str(), saved.refresh_token.as_str()),
        ("new-access", "new-refresh")
    );
    assert_eq!(saved.expires_at, 4_000_000_000 + 7_776_000);
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(dir.path().join("trakt_token.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    // The new token worked: the backup of the previous one is gone.
    assert!(!dir.path().join("trakt_token.json.bak").exists());
    // A second client (another process) reads the rotated token instead of refreshing again.
    let t2 = trakt(&server, dir.path());
    assert!(t2.ensure_fresh().await.unwrap());
}

#[tokio::test]
async fn trakt_refresh_rejected_is_auth_error_without_retry() {
    let server = MockServer::start().await;
    Mock::given(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    write_token(dir.path(), 60);
    let t = trakt(&server, dir.path());
    let e = t.ensure_fresh().await.unwrap_err();
    assert!(matches!(e, ClientError::Auth(_)), "{e:?}");
    assert!(!e.to_string().contains("old-refresh"));
    assert_eq!(
        load_token(&dir.path().join("trakt_token.json"))
            .unwrap()
            .refresh_token,
        "old-refresh",
        "token untouched"
    );
}

#[tokio::test]
async fn trakt_refresh_retries_a_5xx_once() {
    let server = MockServer::start().await;
    Mock::given(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(502))
        .up_to_n_times(1)
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/oauth/token"))
        .respond_with(fixture("trakt_token_refreshed.json"))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    write_token(dir.path(), 60);
    let t = trakt(&server, dir.path());
    assert!(t.ensure_fresh().await.unwrap());
}

#[tokio::test]
async fn trakt_refresh_failure_is_never_auth_and_keeps_the_token() {
    // 5xx twice while the access token is still valid: keep using it, file untouched.
    let server = MockServer::start().await;
    Mock::given(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(503))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(path("/sync/history"))
        .and(header("Authorization", "Bearer old-access"))
        .respond_with(fixture("trakt_history.json"))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    write_token(dir.path(), 3600);
    let before = std::fs::read(dir.path().join("trakt_token.json")).unwrap();
    let t = trakt(&server, dir.path());
    t.history(10).await.unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("trakt_token.json")).unwrap(),
        before
    );

    // Network down with an expired token: a transient error, not "log in again".
    let dir = tempfile::tempdir().unwrap();
    write_token(dir.path(), -60);
    let before = std::fs::read(dir.path().join("trakt_token.json")).unwrap();
    let cfg = TraktConfig {
        client_id: "cid".into(),
        ..Default::default()
    };
    let t = Trakt::with_base(
        http_client(),
        &cfg,
        dir.path().join("trakt_token.json"),
        "http://127.0.0.1:9",
    )
    .unwrap();
    let e = t.ensure_fresh().await.unwrap_err();
    assert!(
        e.is_transient() && !matches!(e, ClientError::Auth(_)),
        "{e:?}"
    );
    assert_eq!(
        std::fs::read(dir.path().join("trakt_token.json")).unwrap(),
        before
    );
    assert!(t.authed().await);
}

#[tokio::test]
async fn trakt_rotated_token_rejected_restores_the_previous_one() {
    let server = MockServer::start().await;
    Mock::given(path("/oauth/token"))
        .respond_with(fixture("trakt_token_refreshed.json"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/sync/history"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    write_token(dir.path(), 3600);
    let t = trakt(&server, dir.path());
    let main = dir.path().join("trakt_token.json");
    let bak = dir.path().join("trakt_token.json.bak");
    t.ensure_fresh().await.unwrap();
    assert_eq!(load_token(&main).unwrap().refresh_token, "new-refresh");
    assert_eq!(load_token(&bak).unwrap().refresh_token, "old-refresh");
    // The rotated token is refused on first use: the previous pair comes back.
    let e = t.history(10).await.unwrap_err();
    assert_eq!(e.status(), Some(401));
    assert_eq!(load_token(&main).unwrap().refresh_token, "old-refresh");
    assert!(!bak.exists());
    // And a missing main file falls back to a backup.
    std::fs::rename(&main, &bak).unwrap();
    assert!(trakt(&server, dir.path()).authed().await);
}

#[tokio::test]
async fn trakt_device_login() {
    let server = MockServer::start().await;
    Mock::given(path("/oauth/device/code"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "device_code": "dc", "user_code": "ABCD1234", "verification_url": "https://trakt.tv/activate", "expires_in": 600, "interval": 5})))
        .mount(&server)
        .await;
    Mock::given(path("/oauth/device/token"))
        .respond_with(ResponseTemplate::new(400))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(path("/oauth/device/token"))
        .respond_with(fixture("trakt_token_refreshed.json"))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let t = trakt(&server, dir.path());
    let code = t.device_code().await.unwrap();
    assert_eq!(code.user_code, "ABCD1234");
    assert!(
        !t.poll_device_token(&code.device_code).await.unwrap(),
        "still pending"
    );
    assert!(t.poll_device_token(&code.device_code).await.unwrap());
    assert!(t.authed().await);
}

// ------------------------------------------------------------------ MDBList

#[tokio::test]
async fn mdblist_lookup_caches_hits_and_misses() {
    let server = MockServer::start().await;
    Mock::given(path("/imdb/movie/tt2543164"))
        .and(query_param("apikey", "mdb-key"))
        .respond_with(fixture("mdblist_movie.json"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/imdb/movie/tt0000001"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/tmdb/movie/42"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    let store = Store::open_in_memory().unwrap();
    let m = Mdblist::with_base(http_client(), "mdb-key", &server.uri()).unwrap();
    let ids = LookupIds {
        imdb: Some("tt2543164".into()),
        ..Default::default()
    };
    let d = m.lookup(&store, Kind::Movie, &ids).await.unwrap().unwrap();
    assert_eq!(
        (d["imdb"].as_str(), d["rt"].as_str(), d["aud"].as_str()),
        (Some("7.9"), Some("94%"), Some("82%"))
    );
    m.lookup(&store, Kind::Movie, &ids).await.unwrap().unwrap(); // cached
    let unknown = LookupIds {
        imdb: Some("tt0000001".into()),
        tmdb: Some("42".into()),
        ..Default::default()
    };
    assert!(m
        .lookup(&store, Kind::Movie, &unknown)
        .await
        .unwrap()
        .is_none());
    assert!(
        m.lookup(&store, Kind::Movie, &unknown)
            .await
            .unwrap()
            .is_none(),
        "404s are cached"
    );

    // Ratings now show on the Info page for a Jellyfin movie with that IMDb id.
    let mut store = store;
    let row = ember_data::store::write::JellyfinItemRow {
        id: "jm1".into(),
        kind: "movie".into(),
        title: "Arrival".into(),
        sort_name: "arrival".into(),
        imdb: Some("tt2543164".into()),
        // Own logo and cast photos: nothing for Trakt to fill in, so not stale.
        logo: "http://jf/l.png".into(),
        people: r#"[{"name":"Amy Adams","role":"Louise","image":"http://jf/p.jpg"}]"#.into(),
        ..Default::default()
    };
    store.replace_jellyfin_library(&[row], &[]).unwrap();
    let d = store
        .details(&ItemRef::jf(Kind::Movie, "jm1"))
        .unwrap()
        .unwrap();
    assert_eq!(d.ratings.imdb, "7.9");
    assert!(!d.stale);
}

/// After a 429, a 401 or a network failure, the rest of the pass spends no more requests.
#[tokio::test]
async fn mdblist_circuit_breaker() {
    use ember_data::clients::mdblist::{BLOCK_AUTH, BLOCK_KEY, BLOCK_NETWORK};
    let ids = |i: &str| LookupIds {
        imdb: Some(i.into()),
        ..Default::default()
    };
    let now = ember_data::store::now();
    let used = |s: &Store| {
        s.mdblist_used(&{
            let (y, m, d) = ember_data::text::civil_from_days(ember_data::store::now() / 86400);
            format!("{y:04}-{m:02}-{d:02}")
        })
        .unwrap()
    };
    let until = |s: &Store| s.meta(BLOCK_KEY).unwrap().unwrap().parse::<i64>().unwrap();
    for (status, retry, min, max) in [
        (429, Some("600"), 600, 605),
        (429, None, 1, 86400 + 5),
        (401, None, BLOCK_AUTH, BLOCK_AUTH + 5),
        (503, None, BLOCK_NETWORK, BLOCK_NETWORK + 5),
    ] {
        let server = MockServer::start().await;
        let mut r = ResponseTemplate::new(status);
        if let Some(a) = retry {
            r = r.insert_header("Retry-After", a);
        }
        Mock::given(method("GET"))
            .respond_with(r)
            .expect(1)
            .mount(&server)
            .await;
        let store = Store::open_in_memory().unwrap();
        let m = Mdblist::with_base(http_client(), "k", &server.uri()).unwrap();
        let _ = m.lookup(&store, Kind::Movie, &ids("tt0000001")).await;
        for i in 2..6 {
            let r = m
                .lookup(&store, Kind::Movie, &ids(&format!("tt000000{i}")))
                .await;
            assert!(matches!(r, Ok(None)), "{status}: {r:?}");
        }
        assert_eq!(used(&store), 1, "{status}: one request spent");
        let wait = until(&store) - now;
        assert!((min..=max).contains(&wait), "{status}: {wait}");
        server.verify().await;
    }
    // Network failure.
    let store = Store::open_in_memory().unwrap();
    let m = Mdblist::with_base(http_client(), "k", "http://127.0.0.1:9").unwrap();
    assert!(m
        .lookup(&store, Kind::Movie, &ids("tt0000001"))
        .await
        .is_err());
    assert!(matches!(
        m.lookup(&store, Kind::Movie, &ids("tt0000002")).await,
        Ok(None)
    ));
    assert_eq!(used(&store), 1);
    assert!(until(&store) - now >= BLOCK_NETWORK);
}

#[tokio::test]
async fn mdblist_errors_hide_the_key() {
    let m = Mdblist::with_base(http_client(), "mdb-secret-key", "http://127.0.0.1:9").unwrap();
    let e = m.fetch(Kind::Movie, "imdb", "tt1").await.unwrap_err();
    assert!(!format!("{e} {e:?}").contains("mdb-secret-key"));
}

// ------------------------------------------------------------------ Trakt people / logos

fn jf_movie(store: &mut Store, id: &str, imdb: Option<&str>, tmdb: Option<&str>) -> ItemRef {
    let row = ember_data::store::write::JellyfinItemRow {
        id: id.into(),
        kind: "movie".into(),
        title: "No Time to Die".into(),
        sort_name: "no time to die".into(),
        imdb: imdb.map(Into::into),
        tmdb: tmdb.map(Into::into),
        // Jellyfin knows the names but has no photos.
        people: r#"[{"name":"Daniel Craig","role":"James Bond","image":""}]"#.into(),
        ..Default::default()
    };
    store.replace_jellyfin_library(&[row], &[]).unwrap();
    ItemRef::jf(Kind::Movie, id)
}

/// What makes the Info page `stale` on the Trakt side (MDBList ratings aside).
fn trakt_due(store: &Store, item: &ItemRef) -> bool {
    use ember_data::people;
    let (p, l) = store.trakt_wants(item).unwrap();
    (p && people::due(store, &people::people_key(item)))
        || (l && people::due(store, &people::logo_key(item)))
}

fn people_fixture() -> serde_json::Value {
    serde_json::from_str(include_str!("fixtures/trakt_people.json")).unwrap()
}

#[tokio::test]
async fn trakt_people_and_logo_fill_the_info_page() {
    use ember_data::people;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/movies/tt2382320/people"))
        .and(query_param("extended", "images"))
        .and(header("trakt-api-key", "cid"))
        .respond_with(ResponseTemplate::new(200).set_body_json(people_fixture()))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/movies/tt2382320"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!(
            {"images": {"logo": ["media.trakt.tv/movies/1/medium/logo.webp"]}}
        )))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let tr = trakt(&server, dir.path());
    let mut store = Store::open_in_memory().unwrap();
    let item = jf_movie(&mut store, "jm9", Some("tt2382320"), Some("370172"));

    let d = store.details(&item).unwrap().unwrap();
    assert!(d.stale, "no photos, no logo: ask Trakt");
    assert_eq!(store.trakt_wants(&item).unwrap(), (true, true));

    people::ensure(&store, Some(&tr), &item, true, true).await;
    let d = store.details(&item).unwrap().unwrap();
    assert!(!trakt_due(&store, &item), "both cached");
    assert_eq!(d.logo, "https://media.trakt.tv/movies/1/medium/logo.webp");
    let cast: Vec<_> = d.cast.iter().filter(|p| !p.image.is_empty()).collect();
    assert_eq!(cast.len(), people::CAST_MAX);
    assert_eq!(cast[0].name, "Daniel Craig");
    assert!(d.cast.iter().any(|p| p.role == "Director" && p.name == "Cary Joji Fukunaga"));

    // Cached for the TTL: a second open makes no request (`expect(1)` above).
    people::ensure(&store, Some(&tr), &item, true, true).await;
    // ...and is due again once it is older than that.
    let k = people::people_key(&item);
    let data = store.trakt_get(&k).unwrap().unwrap().1;
    store
        .trakt_put_at(&k, &data, ember_data::store::now() - people::TTL - 1)
        .unwrap();
    assert!(people::due(&store, &k));
    assert!(trakt_due(&store, &item));
}

#[tokio::test]
async fn trakt_people_tmdb_only_goes_through_search() {
    use ember_data::people;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/search/tmdb/370172"))
        .and(query_param("type", "movie"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!(
            [{"type": "movie", "movie": {"title": "No Time to Die", "ids": {"trakt": 4242, "tmdb": 370172}}}]
        )))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/movies/4242/people"))
        .respond_with(ResponseTemplate::new(200).set_body_json(people_fixture()))
        .expect(1)
        .mount(&server)
        .await;
    // A bare TMDb number in a title path would be read as a Trakt id.
    Mock::given(method("GET"))
        .and(path("/movies/370172/people"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(0)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let tr = trakt(&server, dir.path());
    let mut store = Store::open_in_memory().unwrap();
    let item = jf_movie(&mut store, "jm8", None, Some("370172"));
    people::ensure(&store, Some(&tr), &item, true, false).await;
    assert_eq!(people::cached_people(&store, &item)[0].name, "Daniel Craig");
}

#[tokio::test]
async fn trakt_people_misses_are_cached_errors_retry_soon() {
    use ember_data::people;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/movies/tt0000001/people"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let tr = trakt(&server, dir.path());
    let mut store = Store::open_in_memory().unwrap();
    let item = jf_movie(&mut store, "jm7", Some("tt0000001"), None);
    people::ensure(&store, Some(&tr), &item, true, false).await;
    people::ensure(&store, Some(&tr), &item, true, false).await; // 404 cached: no request
    let d = store.details(&item).unwrap().unwrap();
    assert_eq!(d.cast[0].name, "Daniel Craig", "own cast kept on a miss");
    assert!(!people::due(&store, &people::people_key(&item)));

    // Network error: recorded so the page does not ask in a loop, but due again after RETRY.
    let down = Trakt::with_base(
        http_client(),
        &TraktConfig {
            client_id: "cid".into(),
            ..Default::default()
        },
        dir.path().join("t.json"),
        "http://127.0.0.1:9",
    )
    .unwrap();
    let item = jf_movie(&mut store, "jm6", Some("tt0000002"), None);
    people::ensure(&store, Some(&down), &item, true, true).await;
    let k = people::people_key(&item);
    let (fetched, _) = store.trakt_get(&k).unwrap().unwrap();
    let left = fetched + people::TTL - ember_data::store::now();
    assert!(left <= people::RETRY && left > 0, "retried within the hour");
    assert!(!trakt_due(&store, &item));

    // No Trakt client: a cached miss, never a loop.
    let item = jf_movie(&mut store, "jm5", Some("tt0000003"), None);
    people::ensure(&store, None, &item, true, true).await;
    assert!(!trakt_due(&store, &item));
}

#[test]
fn trakt_secrets_never_debug_print_and_token_file_is_private() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("trakt_token.json");
    let mut t = TraktToken {
        access_token: "acc-SECRET".into(),
        refresh_token: "ref-SECRET".into(),
        expires_in: 100,
        created_at: 1,
        expires_at: 0,
    };
    assert!(!format!("{t:?}").contains("SECRET"));
    // A leftover temp file with wide permissions must not pass them on.
    std::fs::write(p.with_extension("json.tmp"), b"old").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            p.with_extension("json.tmp"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        save_token(&p, &mut t).unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
