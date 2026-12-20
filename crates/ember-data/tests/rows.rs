//! Row-building SQL run directly (sync swallows nothing silently, but these must not error):
//! Trex New / top-recent, fresh Jellyfin additions, Trakt matching.

mod common;

use ember_data::clients::trakt::{TraktIds, TraktTitle};
use ember_data::discover;
use ember_data::model::*;
use ember_data::rows;
use ember_data::store::write::*;
use ember_data::store::Store;
use std::collections::{HashMap, HashSet};

fn catalogue_store() -> Store {
    let mut s = Store::open_in_memory().unwrap();
    s.replace_trex_catalogue(&common::catalogue(400, 60))
        .unwrap();
    s
}

#[test]
fn trex_new_whole_rows_one_copy_no_cam_not_trending() {
    let s = catalogue_store();
    let now_ts = 1_800_000_000;
    let day = 20_833;
    let empty = HashMap::new();
    let new = rows::trex_new(&s, Kind::Movie, "", &[], now_ts, day, &empty).unwrap();
    assert_eq!(new.len(), rows::ROW_BUF);
    let trending = new[..3].to_vec();
    let again = rows::trex_new(&s, Kind::Movie, "", &trending, now_ts, day, &empty).unwrap();
    assert!(
        again.iter().all(|i| !trending.contains(i)),
        "trending titles are skipped"
    );
    let mut dkeys = HashSet::new();
    for it in &again {
        let d = s.details(ProfileId::DEFAULT, it).unwrap().unwrap();
        assert!(
            dkeys.insert((d.title.clone(), d.year)),
            "one copy per title"
        );
    }
    let by_cat = rows::trex_new(&s, Kind::Movie, "m1", &[], now_ts, day, &empty).unwrap();
    assert!(!by_cat.is_empty() && by_cat.len() <= rows::ROW_BUF);
    let shows = rows::trex_new(&s, Kind::Show, "", &[], now_ts, day, &empty).unwrap();
    assert_eq!(shows.len(), rows::ROW_BUF);
    let shows_cat = rows::trex_new(&s, Kind::Show, "s1", &[], now_ts, day, &empty).unwrap();
    assert!(shows_cat.len() <= rows::ROW_BUF);
    rows::trex_top_recent(&s, Kind::Movie, 2025).unwrap();
    rows::trex_top_recent(&s, Kind::Show, 2025).unwrap();
}

fn jf(
    id: &str,
    kind: &str,
    title: &str,
    played: bool,
    pos: i64,
    lp: i64,
    added: i64,
) -> JellyfinItemRow {
    JellyfinItemRow {
        id: id.into(),
        kind: kind.into(),
        title: title.into(),
        sort_name: title.into(),
        year: Some(2020),
        tmdb: Some(format!("7{id}")),
        played,
        position_secs: pos,
        last_played: lp,
        date_added: added,
        ..Default::default()
    }
}

fn library() -> Store {
    let mut s = Store::open_in_memory().unwrap();
    let ep = |id: &str, series: &str, played: bool, lp: i64| JellyfinEpisodeRow {
        id: id.into(),
        series_id: series.into(),
        season: 1,
        episode: 1,
        played,
        last_played: lp,
        ..Default::default()
    };
    s.replace_jellyfin_library(
        &[
            jf("1", "movie", "Fresh Movie", false, 0, 0, 50),
            jf("2", "movie", "Started Movie", false, 100, 10, 60),
            jf("3", "movie", "Seen Movie", true, 0, 300, 40),
            jf("4", "show", "Seen Show", false, 0, 0, 70),
            jf("5", "show", "Fresh Show", false, 0, 0, 80),
        ],
        &[ep("e1", "4", true, 200), ep("e2", "5", false, 0)],
    )
    .unwrap();
    s
}

#[test]
fn jellyfin_fresh_is_unwatched_and_unstarted_newest_first() {
    let s = library();
    let fresh = rows::jellyfin_fresh(&s).unwrap();
    assert_eq!(
        fresh,
        vec![ItemRef::jf(Kind::Show, "5"), ItemRef::jf(Kind::Movie, "1")]
    );
}

#[test]
fn trakt_titles_resolve_jellyfin_first_then_best_trex_copy() {
    let mut s = library();
    let mut cat = common::catalogue(40, 0);
    // Two copies of one title: the 4K one (pref 1) must lose to the normal one.
    cat.movies[0].tmdb = Some("424242".into());
    cat.movies[0].pref = 0;
    cat.movies[1].tmdb = cat.movies[0].tmdb.clone();
    cat.movies[1].pref = 1;
    cat.movies[1].added = cat.movies[0].added + 10;
    let best = cat.movies[0].stream_id;
    let tmdb: i64 = cat.movies[0].tmdb.clone().unwrap().parse().unwrap();
    s.replace_trex_catalogue(&cat).unwrap();
    let t = |title: &str, tmdb: Option<i64>| TraktTitle {
        title: title.into(),
        year: Some(2020),
        ids: TraktIds {
            tmdb,
            ..Default::default()
        },
    };
    let resolved = rows::resolve(
        &s,
        Kind::Movie,
        &[
            t("Fresh Movie", None),
            t("Seen Movie", Some(73)),
            t("x", Some(tmdb)),
            t("nowhere", Some(1)),
        ],
    )
    .unwrap();
    assert_eq!(
        resolved,
        vec![
            rows::Resolved {
                item: ItemRef::jf(Kind::Movie, "1"),
                pref: 0,
                played_default: false,
            },
            rows::Resolved {
                item: ItemRef::jf(Kind::Movie, "3"),
                pref: 0,
                played_default: true,
            },
            rows::Resolved {
                item: ItemRef::trex(Kind::Movie, best.to_string()),
                pref: 0,
                played_default: false,
            },
        ]
    );
}

#[test]
fn day_hash_is_deterministic_and_varies_by_day() {
    let keys: Vec<String> = (0..20).map(|i| format!("tmdb:{}", 1000 + i)).collect();
    assert_eq!(
        discover::day_hash(20_000, 1, &keys[0]),
        discover::day_hash(20_000, 1, &keys[0])
    );
    assert_ne!(
        discover::day_hash(20_000, 1, &keys[0]),
        discover::day_hash(20_000, 2, &keys[0])
    );

    let order_for = |day: i64| -> Vec<String> {
        let mut v = keys.clone();
        v.sort_by_key(|k| discover::day_hash(day, 1, k));
        v
    };
    assert_eq!(order_for(20_000), order_for(20_000));
    assert_ne!(order_for(20_000), order_for(20_001));
}

#[test]
fn profile_watched_keys_cross_source_and_isolated() {
    let mut s = Store::open_in_memory().unwrap();
    let p2 = ProfileId(2);

    // Seed Jellyfin movie (tmdb = "550", played = 1)
    s.replace_jellyfin_library(
        &[JellyfinItemRow {
            id: "jf550".into(),
            kind: "movie".into(),
            title: "Fight Club".into(),
            sort_name: "Fight Club".into(),
            year: Some(1999),
            tmdb: Some("550".into()),
            played: true,
            ..Default::default()
        }],
        &[],
    )
    .unwrap();

    // Seed Trex catalogue: movie 101 (same tmdb "550"), movie 102 (watched by p2), show 200 (started by p2)
    let mut cat = TrexCatalogue::default();
    cat.movies.push(TrexMovieRow {
        stream_id: 101,
        title: "Fight Club".into(),
        norm: "fight club".into(),
        mkey: "fight club".into(),
        year: Some(1999),
        tmdb: Some("550".into()),
        ..Default::default()
    });
    cat.movies.push(TrexMovieRow {
        stream_id: 102,
        title: "Arrival".into(),
        norm: "arrival".into(),
        mkey: "arrival".into(),
        year: Some(2016),
        tmdb: Some("329865".into()),
        ..Default::default()
    });
    cat.series.push(TrexSeriesRow {
        series_id: 200,
        title: "Dark".into(),
        norm: "dark".into(),
        mkey: "dark".into(),
        year: Some(2017),
        tmdb: Some("70523".into()),
        ..Default::default()
    });
    s.replace_trex_catalogue(&cat).unwrap();
    s.put_trex_details(
        "show",
        "200",
        &serde_json::json!({}),
        Some(&[TrexEpisodeRow {
            id: "ep201".into(),
            season: 1,
            episode: 1,
            duration_secs: 3600,
            ..Default::default()
        }]),
    )
    .unwrap();

    // Profile 2 finishes Trex movie 102 and starts Trex show 200 (episode ep201).
    s.mark_watched(p2, &ItemRef::trex(Kind::Movie, "102"), true)
        .unwrap();
    assert!(s
        .record_progress(p2, &ItemRef::trex(Kind::Episode, "ep201"), 600, 3600)
        .unwrap());

    // Trakt watched cache for DEFAULT profile.
    s.trakt_put("watched:movie", r#"["imdb:tt0137523"]"#)
        .unwrap();

    let default_keys = s.profile_watched_keys(ProfileId::DEFAULT).unwrap();
    let p2_keys = s.profile_watched_keys(p2).unwrap();

    let (fc_primary, fc_trex_keys) =
        discover::item_keys(&s, &ItemRef::trex(Kind::Movie, "101"));
    assert_eq!(fc_primary, "tmdb:550");
    assert!(
        !default_keys.is_disjoint(&fc_trex_keys),
        "default profile watched keys should match Trex copy of tmdb:550"
    );
    assert!(default_keys.contains("tmdb:550"));
    assert!(default_keys.contains("imdb:tt0137523"));
    assert!(!default_keys.contains("tmdb:329865"));
    assert!(!default_keys.contains("tmdb:70523"));

    assert!(p2_keys.contains("tmdb:329865"));
    assert!(p2_keys.contains("ref:trex:movie:102"));
    assert!(p2_keys.contains("tmdb:70523"));
    assert!(p2_keys.contains("ref:trex:show:200"));
    assert!(!p2_keys.contains("tmdb:550"));
    assert!(!p2_keys.contains("imdb:tt0137523"));
}

#[test]
fn blend_trakt_prefers_trending_and_dedupes() {
    let mk = |title: &str, tmdb: Option<i64>, imdb: Option<&str>| TraktTitle {
        title: title.into(),
        year: Some(2024),
        ids: TraktIds {
            tmdb,
            imdb: imdb.map(str::to_string),
            ..Default::default()
        },
    };
    let trending = vec![
        mk("Trend One", Some(101), Some("tt0101")),
        mk("Trend Two", Some(102), None),
    ];
    let weekly = vec![
        mk("Trend Two Dup TMDb", Some(102), Some("tt0102")),
        mk("Trend One Dup IMDb", None, Some("tt0101")),
        mk("Weekly Three", Some(103), Some("tt0103")),
        mk("Weekly Four", None, Some("tt0104")),
    ];
    let blended = rows::blend_trakt(&trending, &weekly);
    let titles: Vec<_> = blended.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(
        titles,
        vec!["Trend One", "Trend Two", "Weekly Three", "Weekly Four"]
    );
}

#[test]
fn apply_cooldown_puts_fresh_first_and_backfills_oldest() {
    let last_seen = HashMap::from([
        ("k1".to_string(), 100),
        ("k2".to_string(), 105),
        ("k3".to_string(), 102),
    ]);
    let mixed = vec!["k1", "f1", "k2", "f2", "k3"];
    let out = rows::apply_cooldown(mixed, &last_seen, |k| (*k).to_string());
    assert_eq!(out, vec!["f1", "f2", "k1", "k3", "k2"]);

    let all_cooled = vec!["k1", "k2", "k3"];
    let backfill = rows::apply_cooldown(all_cooled, &last_seen, |k| (*k).to_string());
    assert_eq!(backfill, vec!["k1", "k3", "k2"]);
}

#[tokio::test]
async fn spotlight_respects_14_day_cooldown_and_rotates_past_top_12() {
    let mut s = Store::open_in_memory().unwrap();
    let mut jf_rows = Vec::new();
    for i in 1..=16 {
        jf_rows.push(JellyfinItemRow {
            id: format!("jf{i}"),
            kind: "movie".into(),
            title: format!("JF Movie {i}"),
            sort_name: format!("JF Movie {i}"),
            year: Some(2020 + (i % 5)),
            tmdb: Some(format!("{}", 8000 + i)),
            poster: format!("https://img/{i}.jpg"),
            backdrop: format!("https://img/bd_{i}.jpg"),
            date_added: 1_700_000_000 + i64::from(i) * 100,
            ..Default::default()
        });
    }
    s.replace_jellyfin_library(&jf_rows, &[]).unwrap();

    let mut cat = TrexCatalogue::default();
    let mut resolved_movies = Vec::new();
    for i in 1..=14 {
        let sid = 500 + i;
        cat.movies.push(TrexMovieRow {
            stream_id: sid,
            title: format!("Trex Movie {i}"),
            norm: format!("trex movie {i}"),
            mkey: format!("trex movie {i}"),
            year: Some(2022),
            tmdb: Some(format!("{}", 9000 + i)),
            icon: format!("https://img/tx_{i}.jpg"),
            added: 1_700_000_000 + i,
            ..Default::default()
        });
        resolved_movies.push(rows::Resolved {
            item: ItemRef::trex(Kind::Movie, sid.to_string()),
            pref: 0,
            played_default: false,
        });
    }
    s.replace_trex_catalogue(&cat).unwrap();
    for i in 1..=14 {
        let sid = 500 + i;
        s.put_trex_details(
            "movie",
            &sid.to_string(),
            &serde_json::json!({"backdrop_path": [format!("https://img/tx_bd_{i}.jpg")]}),
            None,
        )
        .unwrap();
    }

    let clients = rows::Clients {
        http: reqwest::Client::new(),
        jellyfin: None,
        xtream: None,
        trakt: None,
        mdblist: None,
    };

    let day100 = rows::spotlight(&mut s, &clients, &resolved_movies, &[], 100).await;
    assert_eq!(day100.len(), rows::SPOT_BUF);

    // Mark day 100 impressions for the first 5 slides.
    let top5_keys: Vec<String> = day100[..rows::SPOT_N]
        .iter()
        .map(|it| discover::item_keys(&s, it).0)
        .collect();
    s.record_impressions(100, 0, "spotlight", &top5_keys)
        .unwrap();

    let day101 = rows::spotlight(&mut s, &clients, &resolved_movies, &[], 101).await;
    assert_eq!(day101.len(), rows::SPOT_BUF);
    assert_ne!(
        day101[..rows::SPOT_N],
        day100[..rows::SPOT_N],
        "day 101 must rotate to different slides"
    );
    // The 5 items shown on day 100 must be cooled down out of the top 5 on day 101.
    let day101_top5: HashSet<String> = day101[..rows::SPOT_N]
        .iter()
        .map(|it| discover::item_keys(&s, it).0)
        .collect();
    for k in &top5_keys {
        assert!(
            !day101_top5.contains(k),
            "day 100 slide {k} should be cooled down on day 101"
        );
    }

    // Also verify #1 newest Jellyfin item (jf16) is not pinned forever across days.
    let top16_first = &day100[0];
    let mut rotated_past_first = false;
    for d in 101..=105 {
        let spot_d = rows::spotlight(&mut s, &clients, &resolved_movies, &[], d).await;
        if &spot_d[0] != top16_first {
            rotated_past_first = true;
            break;
        }
    }
    assert!(rotated_past_first, "spotlight must rotate past #1 item");
}

#[test]
fn trex_new_rotates_older_pool_when_no_recent_additions() {
    let mut s = Store::open_in_memory().unwrap();
    let now_ts = 1_800_000_000i64;
    let thirty_days_ago = now_ts - 30 * 86400;
    let two_days_ago = now_ts - 2 * 86400;

    let mut cat = TrexCatalogue::default();
    for i in 1..=30 {
        cat.movies.push(TrexMovieRow {
            stream_id: 2000 + i,
            title: format!("Older Movie {i}"),
            norm: format!("older movie {i}"),
            mkey: format!("older movie {i}"),
            year: Some(2023),
            tmdb: Some(format!("{}", 20_000 + i)),
            icon: format!("https://img/old_{i}.jpg"),
            added: thirty_days_ago + i * 10,
            pref: 0,
            ..Default::default()
        });
    }
    s.replace_trex_catalogue(&cat).unwrap();

    let empty = HashMap::new();
    let d100 = rows::trex_new(&s, Kind::Movie, "", &[], now_ts, 100, &empty).unwrap();
    let d101 = rows::trex_new(&s, Kind::Movie, "", &[], now_ts, 101, &empty).unwrap();
    assert_eq!(d100.len(), 30);
    assert_eq!(d101.len(), 30);
    assert_ne!(
        d100, d101,
        "older pool must rotate deterministically across days"
    );

    // Add 2 recent movies within the last 14 days; they must stay pinned at the front.
    cat.movies.push(TrexMovieRow {
        stream_id: 9001,
        title: "Very Recent One".into(),
        norm: "very recent one".into(),
        mkey: "very recent one".into(),
        year: Some(2025),
        tmdb: Some("90001".into()),
        icon: "https://img/rec1.jpg".into(),
        added: two_days_ago,
        pref: 0,
        ..Default::default()
    });
    cat.movies.push(TrexMovieRow {
        stream_id: 9002,
        title: "Very Recent Two".into(),
        norm: "very recent two".into(),
        mkey: "very recent two".into(),
        year: Some(2025),
        tmdb: Some("90002".into()),
        icon: "https://img/rec2.jpg".into(),
        added: two_days_ago + 3600,
        pref: 0,
        ..Default::default()
    });
    s.replace_trex_catalogue(&cat).unwrap();

    let d100_pin = rows::trex_new(&s, Kind::Movie, "", &[], now_ts, 100, &empty).unwrap();
    let d101_pin = rows::trex_new(&s, Kind::Movie, "", &[], now_ts, 101, &empty).unwrap();
    assert_eq!(
        &d100_pin[..2],
        &[
            ItemRef::trex(Kind::Movie, "9002"),
            ItemRef::trex(Kind::Movie, "9001"),
        ]
    );
    assert_eq!(
        &d101_pin[..2],
        &[
            ItemRef::trex(Kind::Movie, "9002"),
            ItemRef::trex(Kind::Movie, "9001"),
        ]
    );
    assert_ne!(&d100_pin[2..], &d101_pin[2..]);
}

#[tokio::test]
async fn trex_trending_buffers_up_to_40_and_demotes_7_day_cooldown() {
    let mut s = Store::open_in_memory().unwrap();
    let mut cat = TrexCatalogue::default();
    let mut resolved = Vec::new();
    for i in 1..=50 {
        let sid = 3000 + i;
        cat.movies.push(TrexMovieRow {
            stream_id: sid,
            title: format!("Trending Movie {i}"),
            norm: format!("trending movie {i}"),
            mkey: format!("trending movie {i}"),
            year: Some(2024),
            tmdb: Some(format!("{}", 30_000 + i)),
            icon: format!("https://img/tr_{i}.jpg"),
            added: 1_750_000_000 + i,
            pref: 0,
            ..Default::default()
        });
        resolved.push(rows::Resolved {
            item: ItemRef::trex(Kind::Movie, sid.to_string()),
            pref: 0,
            played_default: false,
        });
    }
    s.replace_trex_catalogue(&cat).unwrap();
    let clients = rows::Clients {
        http: reqwest::Client::new(),
        jellyfin: None,
        xtream: None,
        trakt: None,
        mdblist: None,
    };

    let empty = HashMap::new();
    let buf = rows::trex_trending(&mut s, &clients, Kind::Movie, &resolved, 2025, 105, &empty).await;
    assert_eq!(buf.len(), rows::ROW_BUF);

    // Put the first 3 items in 7-day cooldown (day 104), and item 4 in expired cooldown (day 90).
    let last_seen = HashMap::from([
        ("tmdb:30001".to_string(), 104),
        ("tmdb:30002".to_string(), 102),
        ("tmdb:30003".to_string(), 103),
        ("tmdb:30004".to_string(), 90),
    ]);
    let demoted =
        rows::trex_trending(&mut s, &clients, Kind::Movie, &resolved, 2025, 105, &last_seen).await;
    assert_eq!(demoted.len(), rows::ROW_BUF);
    // Item 30004 (expired day 90) stays at the front ahead of 30005..; active cooled-down 30001..30003 are demoted past item 40.
    assert_eq!(demoted[0], ItemRef::trex(Kind::Movie, "3004"));
    assert!(!demoted[..10].contains(&ItemRef::trex(Kind::Movie, "3001")));
    assert!(!demoted[..10].contains(&ItemRef::trex(Kind::Movie, "3002")));
    assert!(!demoted[..10].contains(&ItemRef::trex(Kind::Movie, "3003")));
}
