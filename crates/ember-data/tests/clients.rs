//! Client tests against hand-authored JSON fixtures (shaped after the real APIs; no
//! credentials exist to record live responses) served by a local wiremock server.

use ember_data::catalogue::{live_from, sanity_check, CatalogueBuilder};
use ember_data::clients::bazarr::{find_subtitles_via_bazarr_with_delays, Bazarr, BazarrTarget};
use ember_data::clients::jellyfin::{Jellyfin, PlaybackReport, Routes};
use ember_data::clients::mdblist::{LookupIds, Mdblist};
use ember_data::clients::opensubtitles::{OpenSubtitles, RemoteSubtitle};
use ember_data::clients::trakt::{load_token, save_token, Trakt, TraktToken};
use ember_data::clients::xtream::{StreamKind, Xtream};
use ember_data::clients::{http_client, ClientError};
use ember_data::config::{BazarrConfig, JellyfinConfig, TraktConfig, XtreamConfig};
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
    let p = store.trex_search(ProfileId::DEFAULT, &q).unwrap();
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
        .episodes(ProfileId::DEFAULT, &ItemRef::trex(Kind::Show, "301"), 1)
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
    let show = ItemRef::jf(Kind::Show, "js1");
    let d = store.details(ProfileId::DEFAULT, &show).unwrap().unwrap();
    // The server's played/resume state is not read: watch state is Ember's own, per profile.
    assert_eq!(d.play_label, "Play S1 · E1");
    store
        .mark_watched(ProfileId::DEFAULT, &ItemRef::jf(Kind::Episode, "je1"), true)
        .unwrap();
    store
        .record_progress(
            ProfileId::DEFAULT,
            &ItemRef::jf(Kind::Episode, "je2"),
            600,
            3000,
        )
        .unwrap();
    let d = store.details(ProfileId::DEFAULT, &show).unwrap().unwrap();
    assert_eq!(d.play_label, "Resume S1 · E2");
    assert_eq!(d.cast[0].role, "Created by");
    let wall = store
        .jellyfin_wall(ProfileId::DEFAULT, Kind::Movie, WallSort::Title)
        .unwrap();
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
        .details(ProfileId::DEFAULT, &ItemRef::jf(Kind::Movie, "jm1"))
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

    let d = store.details(ProfileId::DEFAULT, &item).unwrap().unwrap();
    assert!(d.stale, "no photos, no logo: ask Trakt");
    assert_eq!(store.trakt_wants(&item).unwrap(), (true, true));

    people::ensure(&store, Some(&tr), &item, true, true).await;
    let d = store.details(ProfileId::DEFAULT, &item).unwrap().unwrap();
    assert!(!trakt_due(&store, &item), "both cached");
    assert_eq!(d.logo, "https://media.trakt.tv/movies/1/medium/logo.webp");
    let cast: Vec<_> = d.cast.iter().filter(|p| !p.image.is_empty()).collect();
    assert_eq!(cast.len(), people::CAST_MAX);
    assert_eq!(cast[0].name, "Daniel Craig");
    assert!(d
        .cast
        .iter()
        .any(|p| p.role == "Director" && p.name == "Cary Joji Fukunaga"));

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
    let d = store.details(ProfileId::DEFAULT, &item).unwrap().unwrap();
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

// ------------------------------------------------------------------ Bazarr

const BAZARR_KEY: &str = "bazarr-secret-key-xyz";

fn bazarr(server: &MockServer) -> Bazarr {
    Bazarr::new(
        http_client(),
        &BazarrConfig {
            url: format!("{}/", server.uri()),
            api_key: BAZARR_KEY.into(),
            languages: vec![],
        },
    )
    .unwrap()
}

#[tokio::test]
async fn bazarr_movie_matching_and_fallback_languages() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/movies"))
        .and(query_param("start", "0"))
        .and(query_param("length", "-1"))
        .and(header("X-API-KEY", BAZARR_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [
                {
                    "radarrId": 10,
                    "title": "Arrival",
                    "year": 2016,
                    "tmdbId": 329865,
                    "imdbId": "tt2543164",
                    "missing_subtitles": [
                        { "code2": "en", "forced": false, "hi": true }
                    ]
                },
                {
                    "radarrId": 20,
                    "title": "The Matrix",
                    "year": 1999,
                    "tmdbId": "603",
                    "imdbId": "tt0133093",
                    "missing_subtitles": []
                }
            ]
        })))
        .mount(&server)
        .await;

    // Arrival: uses missing_subtitles (en, forced=false, hi=true)
    Mock::given(method("PATCH"))
        .and(path("/api/movies/subtitles"))
        .and(header("X-API-KEY", BAZARR_KEY))
        .and(query_param("radarrid", "10"))
        .and(query_param("language", "en"))
        .and(query_param("forced", "false"))
        .and(query_param("hi", "true"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    // Matrix: missing_subtitles is empty -> falls back to ["en", "tr"]
    Mock::given(method("PATCH"))
        .and(path("/api/movies/subtitles"))
        .and(header("X-API-KEY", BAZARR_KEY))
        .and(query_param("radarrid", "20"))
        .and(query_param("language", "en"))
        .and(query_param("forced", "false"))
        .and(query_param("hi", "false"))
        .respond_with(ResponseTemplate::new(204))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/api/movies/subtitles"))
        .and(header("X-API-KEY", BAZARR_KEY))
        .and(query_param("radarrid", "20"))
        .and(query_param("language", "tr"))
        .and(query_param("forced", "false"))
        .and(query_param("hi", "false"))
        .respond_with(ResponseTemplate::new(204))
        .expect(2)
        .mount(&server)
        .await;

    let bz = bazarr(&server);

    // 1. Match by tmdbId (integer in JSON)
    let r1 = bz
        .search_and_download(&BazarrTarget::Movie {
            tmdb: Some("329865".into()),
            imdb: None,
            title: "Wrong Title".into(),
            year: None,
        })
        .await
        .unwrap();
    assert!(r1.matched);
    assert_eq!(r1.requested, 1);
    assert_eq!(r1.languages, vec!["en"]);

    // 2. Match by imdbId (case-insensitive)
    let r2 = bz
        .search_and_download(&BazarrTarget::Movie {
            tmdb: None,
            imdb: Some("TT0133093".into()),
            title: "Wrong Title".into(),
            year: None,
        })
        .await
        .unwrap();
    assert!(r2.matched);
    assert_eq!(r2.requested, 2);
    assert_eq!(r2.languages, vec!["en", "tr"]);

    // 3. Match by title + year fallback
    let r3 = bz
        .search_and_download(&BazarrTarget::Movie {
            tmdb: None,
            imdb: None,
            title: "The Matrix".into(),
            year: Some(1999),
        })
        .await
        .unwrap();
    assert!(r3.matched);
    assert_eq!(r3.requested, 2);

    // 4. Unmatched item
    let r4 = bz
        .search_and_download(&BazarrTarget::Movie {
            tmdb: Some("999999".into()),
            imdb: None,
            title: "Nonexistent".into(),
            year: Some(2025),
        })
        .await
        .unwrap();
    assert!(!r4.matched);
    assert_eq!(r4.requested, 0);
    assert!(r4.languages.is_empty());
}

#[tokio::test]
async fn bazarr_episode_matching_and_download() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/series"))
        .and(query_param("start", "0"))
        .and(query_param("length", "-1"))
        .and(header("X-API-KEY", BAZARR_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [
                {
                    "sonarrSeriesId": 42,
                    "title": "Severance",
                    "tvdbId": 371980,
                    "imdbId": "tt11280740"
                }
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/episodes"))
        .and(query_param("seriesid[]", "42"))
        .and(header("X-API-KEY", BAZARR_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [
                {
                    "sonarrEpisodeId": 701,
                    "season": 1,
                    "episode": 2,
                    "missing_subtitles": [
                        { "code2": "tr", "forced": false, "hi": false }
                    ]
                }
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/api/episodes/subtitles"))
        .and(header("X-API-KEY", BAZARR_KEY))
        .and(query_param("seriesid", "42"))
        .and(query_param("episodeid", "701"))
        .and(query_param("language", "tr"))
        .and(query_param("forced", "false"))
        .and(query_param("hi", "false"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let bz = bazarr(&server);
    let res = bz
        .search_and_download(&BazarrTarget::Episode {
            tvdb: Some("371980".into()),
            imdb: None,
            title: "Severance".into(),
            season: 1,
            episode: 2,
        })
        .await
        .unwrap();
    assert!(res.matched);
    assert_eq!(res.requested, 1);
    assert_eq!(res.languages, vec!["tr"]);
}

#[tokio::test]
async fn bazarr_find_subtitles_end_to_end_with_jellyfin() {
    let bz_server = MockServer::start().await;
    let jf_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/movies"))
        .and(header("X-API-KEY", BAZARR_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [
                {
                    "radarrId": 10,
                    "title": "Arrival",
                    "year": 2016,
                    "tmdbId": "329865",
                    "missing_subtitles": [{ "code2": "en", "forced": false, "hi": false }]
                }
            ]
        })))
        .mount(&bz_server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/api/movies/subtitles"))
        .and(query_param("radarrid", "10"))
        .and(query_param("language", "en"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&bz_server)
        .await;

    // First PlaybackInfo (before search): 1 embedded stream (index 2).
    Mock::given(method("GET"))
        .and(path("/Items/jm1/PlaybackInfo"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "MediaSources": [{
                "MediaStreams": [
                    { "Type": "Video", "Index": 0 },
                    {
                        "Type": "Subtitle",
                        "Index": 2,
                        "Language": "eng",
                        "DisplayTitle": "English",
                        "Codec": "subrip",
                        "IsTextSubtitleStream": true,
                        "IsExternal": false
                    },
                    {
                        "Type": "Subtitle",
                        "Index": 3,
                        "Language": "eng",
                        "DisplayTitle": "PGS",
                        "Codec": "PGSSUB",
                        "IsTextSubtitleStream": false,
                        "IsExternal": false
                    }
                ]
            }]
        })))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&jf_server)
        .await;

    // Refresh call
    Mock::given(method("POST"))
        .and(path("/Items/jm1/Refresh"))
        .and(query_param("MetadataRefreshMode", "Default"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&jf_server)
        .await;

    // Second PlaybackInfo (after refresh): new external SRT stream (index 4).
    Mock::given(method("GET"))
        .and(path("/Items/jm1/PlaybackInfo"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "MediaSources": [{
                "MediaStreams": [
                    { "Type": "Video", "Index": 0 },
                    {
                        "Type": "Subtitle",
                        "Index": 2,
                        "Language": "eng",
                        "DisplayTitle": "English",
                        "Codec": "subrip",
                        "IsTextSubtitleStream": true,
                        "IsExternal": false
                    },
                    {
                        "Type": "Subtitle",
                        "Index": 4,
                        "Language": "eng",
                        "DisplayTitle": "English (External)",
                        "Codec": "srt",
                        "IsTextSubtitleStream": true,
                        "IsExternal": true
                    }
                ]
            }]
        })))
        .mount(&jf_server)
        .await;

    let bz = bazarr(&bz_server);
    let jf = jellyfin(&jf_server);
    assert_eq!(
        jf.subtitle_url("jm1", 4, "srt"),
        format!(
            "{}/Videos/jm1/jm1/Subtitles/4/0/Stream.srt",
            jf_server.uri()
        )
    );

    let outcome = find_subtitles_via_bazarr_with_delays(
        &bz,
        &jf,
        "jm1",
        &BazarrTarget::Movie {
            tmdb: Some("329865".into()),
            imdb: None,
            title: "Arrival".into(),
            year: Some(2016),
        },
        &[Duration::from_millis(5), Duration::from_millis(5)],
    )
    .await
    .unwrap();

    assert!(outcome.matched);
    assert_eq!(outcome.requested_languages, vec!["en"]);
    assert_eq!(outcome.added.len(), 1);
    assert_eq!(outcome.added[0].index, 4);
    assert!(outcome.added[0].is_external);
    assert_eq!(outcome.all.len(), 2);
}

#[test]
fn store_bazarr_target_lookup() {
    use ember_data::store::write::{JellyfinEpisodeRow, JellyfinItemRow};

    let mut store = Store::open_in_memory().unwrap();
    store
        .replace_jellyfin_library(
            &[
                JellyfinItemRow {
                    id: "m1".into(),
                    kind: "movie".into(),
                    title: "Arrival".into(),
                    sort_name: "Arrival".into(),
                    year: Some(2016),
                    imdb: Some("tt2543164".into()),
                    tmdb: Some("329865".into()),
                    tvdb: None,
                    overview: String::new(),
                    genres: String::new(),
                    runtime_secs: 6960,
                    played: false,
                    position_secs: 0,
                    last_played: 0,
                    date_added: 0,
                    unplayed: 0,
                    season_count: 0,
                    rating: None,
                    poster: String::new(),
                    backdrop: String::new(),
                    logo: String::new(),
                    fileinfo: String::new(),
                    people: "[]".into(),
                },
                JellyfinItemRow {
                    id: "s1".into(),
                    kind: "show".into(),
                    title: "Severance".into(),
                    sort_name: "Severance".into(),
                    year: Some(2022),
                    imdb: Some("tt11280740".into()),
                    tmdb: None,
                    tvdb: Some("371980".into()),
                    overview: String::new(),
                    genres: String::new(),
                    runtime_secs: 3000,
                    played: false,
                    position_secs: 0,
                    last_played: 0,
                    date_added: 0,
                    unplayed: 1,
                    season_count: 1,
                    rating: None,
                    poster: String::new(),
                    backdrop: String::new(),
                    logo: String::new(),
                    fileinfo: String::new(),
                    people: "[]".into(),
                },
            ],
            &[JellyfinEpisodeRow {
                id: "e1".into(),
                series_id: "s1".into(),
                series_name: "Severance".into(),
                season: 1,
                episode: 2,
                title: "Half Loop".into(),
                overview: String::new(),
                runtime_secs: 3000,
                played: false,
                position_secs: 0,
                last_played: 0,
                thumb: String::new(),
                fileinfo: String::new(),
            }],
        )
        .unwrap();

    assert_eq!(
        store
            .bazarr_target(&ItemRef::jf(Kind::Movie, "m1"))
            .unwrap(),
        Some(BazarrTarget::Movie {
            tmdb: Some("329865".into()),
            imdb: Some("tt2543164".into()),
            title: "Arrival".into(),
            year: Some(2016),
        })
    );
    assert_eq!(
        store
            .bazarr_target(&ItemRef::jf(Kind::Episode, "e1"))
            .unwrap(),
        Some(BazarrTarget::Episode {
            tvdb: Some("371980".into()),
            imdb: Some("tt11280740".into()),
            title: "Severance".into(),
            season: 1,
            episode: 2,
        })
    );
    assert_eq!(
        store.bazarr_target(&ItemRef::jf(Kind::Show, "s1")).unwrap(),
        None
    );
    assert_eq!(
        store
            .bazarr_target(&ItemRef::trex(Kind::Movie, "m1"))
            .unwrap(),
        None
    );
}

// ------------------------------------------------------------------ OpenSubtitles & subtitle_lookup

#[tokio::test]
async fn opensubtitles_search_movie_and_episode() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/subtitles/movie/tt0133093.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "subtitles": [
                { "lang": "spa", "url": "https://subs.example/es.srt" },
                { "lang": "tur", "url": "https://subs.example/tr-1.srt" },
                { "lang": "eng", "url": "https://subs.example/en-1.srt" },
                { "lang": "tur", "url": "https://subs.example/tr-2.srt" }
            ]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/subtitles/series/tt0903747:2:5.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "subtitles": [
                { "lang": "eng", "url": "https://subs.example/ep-en.srt" },
                { "lang": "tur", "url": "https://subs.example/ep-tr.srt" }
            ]
        })))
        .mount(&server)
        .await;

    let os = OpenSubtitles::with_base(http_client(), server.uri());
    let movie_subs = os
        .search_movie("tt0133093", &["en".into(), "tr".into()])
        .await
        .unwrap();
    assert_eq!(
        movie_subs,
        vec![
            RemoteSubtitle {
                lang: "en".into(),
                title: "English".into(),
                url: "https://subs.example/en-1.srt".into(),
            },
            RemoteSubtitle {
                lang: "tr".into(),
                title: "Turkish #1".into(),
                url: "https://subs.example/tr-1.srt".into(),
            },
            RemoteSubtitle {
                lang: "tr".into(),
                title: "Turkish #2".into(),
                url: "https://subs.example/tr-2.srt".into(),
            },
        ]
    );

    let ep_subs = os
        .search_episode("tt0903747", 2, 5, &["tr".into(), "en".into()])
        .await
        .unwrap();
    assert_eq!(
        ep_subs,
        vec![
            RemoteSubtitle {
                lang: "tr".into(),
                title: "Turkish".into(),
                url: "https://subs.example/ep-tr.srt".into(),
            },
            RemoteSubtitle {
                lang: "en".into(),
                title: "English".into(),
                url: "https://subs.example/ep-en.srt".into(),
            },
        ]
    );
}

#[tokio::test]
async fn mdblist_resolve_imdb_returns_id_and_handles_404() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/tmdb/movie/603"))
        .and(query_param("apikey", "secret-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "ids": { "imdb": "tt0133093", "tmdb": 603 }
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/tmdb/show/999999"))
        .and(query_param("apikey", "secret-key"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;

    let mdb = Mdblist::with_base(http_client(), "secret-key", &server.uri()).unwrap();
    assert_eq!(
        mdb.resolve_imdb(Kind::Movie, "603").await.unwrap(),
        Some("tt0133093".into())
    );
    assert_eq!(
        mdb.resolve_imdb(Kind::Episode, "999999").await.unwrap(),
        None
    );
}

#[test]
fn store_subtitle_lookup_trex_movie_and_episode() {
    use ember_data::store::write::{TrexCatalogue, TrexEpisodeRow, TrexMovieRow, TrexSeriesRow};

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
        series: vec![TrexSeriesRow {
            series_id: 201,
            title: "Breaking Bad".into(),
            norm: "breaking bad".into(),
            mkey: "breaking bad".into(),
            year: Some(2008),
            tmdb: Some("1396".into()),
            ..Default::default()
        }],
    };
    store.replace_trex_catalogue(&cat).unwrap();
    store
        .mdblist_put(
            "movie:tmdb:603",
            200,
            Some(r#"{"ids":{"imdb":"tt0133093"}}"#),
        )
        .unwrap();
    store
        .put_trex_details(
            "show",
            "201",
            &serde_json::json!({ "info": { "imdb_id": "tt0903747" } }),
            Some(&[TrexEpisodeRow {
                id: "e201".into(),
                season: 2,
                episode: 5,
                title: "Breakage".into(),
                duration_secs: 2800,
                ext: "mp4".into(),
                ..Default::default()
            }]),
        )
        .unwrap();

    let movie = store
        .subtitle_lookup(&ItemRef::trex(Kind::Movie, "101"))
        .unwrap()
        .unwrap();
    assert_eq!(movie.imdb.as_deref(), Some("tt0133093"));
    assert_eq!(movie.tmdb.as_deref(), Some("603"));
    assert_eq!(movie.kind, Kind::Movie);
    assert_eq!(movie.season, None);
    assert_eq!(movie.episode, None);

    let ep = store
        .subtitle_lookup(&ItemRef::trex(Kind::Episode, "e201"))
        .unwrap()
        .unwrap();
    assert_eq!(ep.imdb.as_deref(), Some("tt0903747"));
    assert_eq!(ep.tmdb.as_deref(), Some("1396"));
    assert_eq!(ep.kind, Kind::Episode);
    assert_eq!(ep.season, Some(2));
    assert_eq!(ep.episode, Some(5));

    assert!(store
        .subtitle_lookup(&ItemRef::trex(Kind::Show, "201"))
        .unwrap()
        .is_none());
}
