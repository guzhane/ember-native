//! Row-building SQL run directly (sync swallows nothing silently, but these must not error):
//! Trex New / top-recent, fresh Jellyfin additions, Trakt matching.

mod common;

use ember_data::clients::trakt::{Trakt, TraktIds, TraktTitle};
use ember_data::config::TraktConfig;
use ember_data::discover;
use ember_data::model::*;
use ember_data::rows;
use ember_data::store::write::*;
use ember_data::store::Store;
use std::collections::{HashMap, HashSet};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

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

#[test]
fn daily_picks_quality_floor_interleave_and_cooldown() {
    let mut s = Store::open_in_memory().unwrap();

    // Jellyfin items: valid movie (also shares tmdb with a Trex movie), valid show,
    // low-rated, bogus >= 9.9, and poster-less.
    s.replace_jellyfin_library(
        &[
            JellyfinItemRow {
                id: "jf_dup".into(),
                kind: "movie".into(),
                title: "Shared Masterpiece".into(),
                sort_name: "Shared Masterpiece".into(),
                year: Some(2020),
                tmdb: Some("777001".into()),
                rating: Some(8.2),
                poster: "https://img/jf_dup.jpg".into(),
                ..Default::default()
            },
            JellyfinItemRow {
                id: "jf_show".into(),
                kind: "show".into(),
                title: "JF Great Show".into(),
                sort_name: "JF Great Show".into(),
                year: Some(2021),
                tmdb: Some("777002".into()),
                rating: Some(8.4),
                poster: "https://img/jf_show.jpg".into(),
                ..Default::default()
            },
            JellyfinItemRow {
                id: "jf_low".into(),
                kind: "movie".into(),
                title: "JF Low".into(),
                sort_name: "JF Low".into(),
                year: Some(2020),
                tmdb: Some("777003".into()),
                rating: Some(5.0),
                poster: "https://img/jf_low.jpg".into(),
                ..Default::default()
            },
            JellyfinItemRow {
                id: "jf_bogus".into(),
                kind: "movie".into(),
                title: "JF Bogus".into(),
                sort_name: "JF Bogus".into(),
                year: Some(2020),
                tmdb: Some("777004".into()),
                rating: Some(10.0),
                poster: "https://img/jf_bogus.jpg".into(),
                ..Default::default()
            },
            JellyfinItemRow {
                id: "jf_noposter".into(),
                kind: "movie".into(),
                title: "JF No Poster".into(),
                sort_name: "JF No Poster".into(),
                year: Some(2020),
                tmdb: Some("777005".into()),
                rating: Some(8.1),
                poster: String::new(),
                ..Default::default()
            },
        ],
        &[],
    )
    .unwrap();

    let mut cat = TrexCatalogue::default();
    // Duplicate of jf_dup (same tmdb "777001"): Jellyfin copy must win.
    cat.movies.push(TrexMovieRow {
        stream_id: 9001,
        title: "Shared Masterpiece".into(),
        norm: "shared masterpiece".into(),
        mkey: "shared masterpiece".into(),
        year: Some(2020),
        tmdb: Some("777001".into()),
        rating: Some(8.2),
        icon: "https://img/tx_dup.jpg".into(),
        pref: 0,
        ..Default::default()
    });
    // Cross-source duplicate of jf_dup WITHOUT tmdb (matches via mkey + year).
    cat.movies.push(TrexMovieRow {
        stream_id: 9006,
        title: "Shared Masterpiece".into(),
        norm: "shared masterpiece".into(),
        mkey: "shared masterpiece".into(),
        year: Some(2020),
        tmdb: None,
        rating: Some(8.2),
        icon: "https://img/tx_dup_notmdb.jpg".into(),
        pref: 0,
        ..Default::default()
    });
    // Excluded Trex movies: CAM, low rating, bogus rating, missing poster.
    cat.movies.push(TrexMovieRow {
        stream_id: 9002,
        title: "Trex CAM".into(),
        norm: "trex cam".into(),
        mkey: "trex cam".into(),
        year: Some(2024),
        tmdb: Some("777010".into()),
        rating: Some(8.0),
        icon: "https://img/tx_cam.jpg".into(),
        pref: 2,
        ..Default::default()
    });
    cat.movies.push(TrexMovieRow {
        stream_id: 9003,
        title: "Trex Low".into(),
        norm: "trex low".into(),
        mkey: "trex low".into(),
        year: Some(2022),
        tmdb: Some("777011".into()),
        rating: Some(5.0),
        icon: "https://img/tx_low.jpg".into(),
        pref: 0,
        ..Default::default()
    });
    cat.movies.push(TrexMovieRow {
        stream_id: 9004,
        title: "Trex Bogus".into(),
        norm: "trex bogus".into(),
        mkey: "trex bogus".into(),
        year: Some(2022),
        tmdb: Some("777012".into()),
        rating: Some(9.9),
        icon: "https://img/tx_bogus.jpg".into(),
        pref: 0,
        ..Default::default()
    });
    cat.movies.push(TrexMovieRow {
        stream_id: 9005,
        title: "Trex No Poster".into(),
        norm: "trex no poster".into(),
        mkey: "trex no poster".into(),
        year: Some(2022),
        tmdb: Some("777013".into()),
        rating: Some(8.0),
        icon: String::new(),
        pref: 0,
        ..Default::default()
    });

    // Valid Trex movies (24) and shows (24) with ratings 7.5..8.5.
    for i in 1..=24 {
        cat.movies.push(TrexMovieRow {
            stream_id: 100 + i,
            title: format!("Pick Movie {i}"),
            norm: format!("pick movie {i}"),
            mkey: format!("pick movie {i}"),
            year: Some(2018 + (i % 6) as i32),
            tmdb: Some(format!("{}", 810_000 + i)),
            rating: Some(7.5 + (i % 10) as f64 * 0.1),
            icon: format!("https://img/pm_{i}.jpg"),
            pref: 0,
            ..Default::default()
        });
        cat.series.push(TrexSeriesRow {
            series_id: 200 + i,
            title: format!("Pick Show {i}"),
            norm: format!("pick show {i}"),
            mkey: format!("pick show {i}"),
            year: Some(2018 + (i % 6) as i32),
            tmdb: Some(format!("{}", 820_000 + i)),
            rating: Some(7.5 + (i % 10) as f64 * 0.1),
            cover: format!("https://img/ps_{i}.jpg"),
            pref: 0,
            ..Default::default()
        });
    }
    s.replace_trex_catalogue(&cat).unwrap();

    // Exclude one valid item (e.g. Spotlight overlap).
    let exclude = HashSet::from(["tmdb:810001".to_string()]);
    let day1 = discover::daily_picks(&s, 100, &exclude).unwrap();
    let day2 = discover::daily_picks(&s, 101, &exclude).unwrap();

    assert_eq!(day1.len(), rows::ROW_BUF);
    assert_eq!(day2.len(), rows::ROW_BUF);
    assert_ne!(day1, day2, "daily_picks order must change across days");

    // Excluded items never appear.
    let bad = [
        ItemRef::jf(Kind::Movie, "jf_low"),
        ItemRef::jf(Kind::Movie, "jf_bogus"),
        ItemRef::jf(Kind::Movie, "jf_noposter"),
        ItemRef::trex(Kind::Movie, "9001"),
        ItemRef::trex(Kind::Movie, "9002"),
        ItemRef::trex(Kind::Movie, "9003"),
        ItemRef::trex(Kind::Movie, "9004"),
        ItemRef::trex(Kind::Movie, "9005"),
        ItemRef::trex(Kind::Movie, "9006"),
        ItemRef::trex(Kind::Movie, "101"),
    ];
    for b in &bad {
        assert!(!day1.contains(b), "excluded item {b:?} appeared in daily_picks");
    }

    // Movies and shows alternate 1:1.
    for [a, b] in day1.as_chunks::<2>().0 {
        assert_ne!(a.kind, b.kind, "movies and shows should alternate");
    }

    // When jf_dup appears across a couple days or directly, Trex 9001 never appears.
    // Put top items from day1 into 21-day discovery cooldown; they should be pushed behind fresh items.
    let shown_keys: Vec<String> = day1[..10]
        .iter()
        .map(|it| discover::item_keys(&s, it).0)
        .collect();
    s.record_impressions(100, 0, "discovery", &shown_keys)
        .unwrap();
    let day101 = discover::daily_picks(&s, 101, &exclude).unwrap();
    let top_keys_101: HashSet<String> = day101[..10]
        .iter()
        .map(|it| discover::item_keys(&s, it).0)
        .collect();
    for k in &shown_keys {
        assert!(
            !top_keys_101.contains(k),
            "cooled-down item {k} should be pushed behind fresh items"
        );
    }

    // Exhausted pool: put ALL valid items into cooldown; give tmdb:777001 the oldest day (82)
    // and all others day 95..100 so jf_dup must backfill at position 0 (verifying both
    // Jellyfin-over-Trex preference and oldest-first backfill).
    s.record_impressions(82, 0, "discovery", &["tmdb:777001".to_string()])
        .unwrap();
    let mut newer_keys = vec!["tmdb:777002".to_string()];
    for i in 2..=24 {
        newer_keys.push(format!("tmdb:{}", 810_000 + i));
    }
    for i in 1..=24 {
        newer_keys.push(format!("tmdb:{}", 820_000 + i));
    }
    s.record_impressions(95, 0, "discovery", &newer_keys)
        .unwrap();
    let backfill = discover::daily_picks(&s, 102, &exclude).unwrap();
    assert_eq!(backfill.len(), rows::ROW_BUF);
    assert_eq!(backfill[0], ItemRef::jf(Kind::Movie, "jf_dup"));
    assert!(!backfill.contains(&ItemRef::trex(Kind::Movie, "9001")));
    assert!(!backfill.contains(&ItemRef::trex(Kind::Movie, "9006")));
}

#[test]
fn daily_theme_rotates_themes_and_skips_recent_and_thin_themes() {
    // Tiny store: no theme reaches 8 items -> None.
    let mut tiny = Store::open_in_memory().unwrap();
    let mut tiny_cat = TrexCatalogue::default();
    tiny_cat.categories.push((
        "movie".into(),
        "cat_thr".into(),
        "Thriller".into(),
        "Thriller".into(),
    ));
    for i in 1..=5 {
        tiny_cat.movies.push(TrexMovieRow {
            stream_id: i,
            title: format!("Thin {i}"),
            norm: format!("thin {i}"),
            mkey: format!("thin {i}"),
            year: Some(1995),
            tmdb: Some(format!("{}", 1000 + i)),
            rating: Some(6.9),
            icon: format!("https://img/thin_{i}.jpg"),
            pref: 0,
            categories: vec!["cat_thr".into()],
            ..Default::default()
        });
    }
    tiny.replace_trex_catalogue(&tiny_cat).unwrap();
    assert_eq!(
        discover::daily_theme(&tiny, 100, &HashSet::new()).unwrap(),
        None
    );

    // Rich store: 10 items matching "90s_thrillers" and 18 items matching "2000s_scifi".
    let mut s = Store::open_in_memory().unwrap();
    let mut cat = TrexCatalogue {
        categories: vec![
            ("movie".into(), "c_thr".into(), "Thriller".into(), "Thriller".into()),
            ("movie".into(), "c_sci".into(), "Sci-Fi".into(), "Sci-Fi".into()),
        ],
        ..Default::default()
    };
    for i in 1..=10 {
        cat.movies.push(TrexMovieRow {
            stream_id: 100 + i,
            title: format!("Ninety Thriller {i}"),
            norm: format!("ninety thriller {i}"),
            mkey: format!("ninety thriller {i}"),
            year: Some(1994),
            tmdb: Some(format!("{}", 90_000 + i)),
            rating: Some(6.9),
            icon: format!("https://img/t90_{i}.jpg"),
            pref: 0,
            categories: vec!["c_thr".into()],
            ..Default::default()
        });
    }
    for i in 1..=18 {
        cat.movies.push(TrexMovieRow {
            stream_id: 200 + i,
            title: format!("TwoK SciFi {i}"),
            norm: format!("twok scifi {i}"),
            mkey: format!("twok scifi {i}"),
            year: Some(2005),
            tmdb: Some(format!("{}", 20_000 + i)),
            rating: Some(6.9),
            icon: format!("https://img/sf_{i}.jpg"),
            pref: 0,
            categories: vec!["c_sci".into()],
            ..Default::default()
        });
    }
    s.replace_trex_catalogue(&cat).unwrap();

    let exclude = HashSet::from(["tmdb:20001".to_string(), "tmdb:90001".to_string()]);
    let (id1, title1, items1) = discover::daily_theme(&s, 100, &exclude)
        .unwrap()
        .expect("should pick a theme");
    assert!(items1.len() >= 8);
    assert!(!title1.is_empty());
    assert!(!items1.contains(&ItemRef::trex(Kind::Movie, "201")));
    assert!(!items1.contains(&ItemRef::trex(Kind::Movie, "101")));

    // Record the winning theme on day 100; on day 101 daily_theme must pick the other theme.
    s.record_theme(100, &id1).unwrap();
    let (id2, _title2, items2) = discover::daily_theme(&s, 101, &exclude)
        .unwrap()
        .expect("should pick the non-recent theme");
    assert_ne!(id2, id1);
    assert!(items2.len() >= 8);
    assert!(!items2.contains(&ItemRef::trex(Kind::Movie, "201")));
    assert!(!items2.contains(&ItemRef::trex(Kind::Movie, "101")));
}

#[test]
fn daily_theme_prioritizes_unwatched_and_dedupes_without_tmdb() {
    let mut s = Store::open_in_memory().unwrap();
    // Seed a played Jellyfin movie and an unwatched Jellyfin movie (with tmdb) matching 90s_thrillers.
    s.replace_jellyfin_library(
        &[
            JellyfinItemRow {
                id: "jf_seen_90s".into(),
                kind: "movie".into(),
                title: "Seen Nineties Thriller".into(),
                sort_name: "Seen Nineties Thriller".into(),
                year: Some(1995),
                tmdb: Some("950001".into()),
                genres: "Thriller".into(),
                rating: Some(6.9),
                poster: "https://img/jf_seen_90s.jpg".into(),
                played: true,
                ..Default::default()
            },
            JellyfinItemRow {
                id: "jf_unwatched_90s".into(),
                kind: "movie".into(),
                title: "Unwatched Nineties Thriller".into(),
                sort_name: "Unwatched Nineties Thriller".into(),
                year: Some(1996),
                tmdb: Some("950002".into()),
                genres: "Thriller".into(),
                rating: Some(6.9),
                poster: "https://img/jf_unwatched_90s.jpg".into(),
                played: false,
                ..Default::default()
            },
        ],
        &[],
    )
    .unwrap();

    // Seed Trex copies matching 90s_thrillers, including a no-tmdb duplicate of jf_unwatched_90s.
    let mut cat = TrexCatalogue {
        categories: vec![(
            "movie".into(),
            "c_thr".into(),
            "Thriller".into(),
            "Thriller".into(),
        )],
        ..Default::default()
    };
    cat.movies.push(TrexMovieRow {
        stream_id: 700,
        title: "Unwatched Nineties Thriller".into(),
        norm: "unwatched nineties thriller".into(),
        mkey: "unwatched nineties thriller".into(),
        year: Some(1996),
        tmdb: None,
        rating: Some(6.9),
        icon: "https://img/tx_dup_90s.jpg".into(),
        pref: 0,
        categories: vec!["c_thr".into()],
        ..Default::default()
    });
    for i in 1..=8 {
        cat.movies.push(TrexMovieRow {
            stream_id: 700 + i,
            title: format!("Fresh Thriller {i}"),
            norm: format!("fresh thriller {i}"),
            mkey: format!("fresh thriller {i}"),
            year: Some(1994),
            tmdb: Some(format!("{}", 951_000 + i)),
            rating: Some(6.9),
            icon: format!("https://img/ft_{i}.jpg"),
            pref: 0,
            categories: vec!["c_thr".into()],
            ..Default::default()
        });
    }
    s.replace_trex_catalogue(&cat).unwrap();

    for day in 100..105 {
        let (id, _title, items) = discover::daily_theme(&s, day, &HashSet::new())
            .unwrap()
            .expect("should pick 90s_thrillers");
        assert_eq!(id, "90s_thrillers");
        assert_eq!(items.len(), 10);
        // No-tmdb Trex copy 700 must be deduped against jf_unwatched_90s (same title + year).
        assert!(items.contains(&ItemRef::jf(Kind::Movie, "jf_unwatched_90s")));
        assert!(!items.contains(&ItemRef::trex(Kind::Movie, "700")));
        // Played Jellyfin item must always be placed behind all unwatched items.
        assert_eq!(
            items.last(),
            Some(&ItemRef::jf(Kind::Movie, "jf_seen_90s")),
            "played Jellyfin item should trail unwatched items on day {day}"
        );
    }
}

fn plain_clients(trakt: Option<Trakt>) -> rows::Clients {
    rows::Clients {
        http: reqwest::Client::new(),
        jellyfin: None,
        xtream: None,
        trakt,
        mdblist: None,
    }
}

#[tokio::test]
async fn profile_picks_empty_without_history_or_mylist() {
    let mut s = Store::open_in_memory().unwrap();
    s.replace_jellyfin_library(
        &[JellyfinItemRow {
            id: "jf1".into(),
            kind: "movie".into(),
            title: "Played On Default".into(),
            sort_name: "Played On Default".into(),
            year: Some(2020),
            tmdb: Some("71001".into()),
            genres: "Sci-Fi".into(),
            rating: Some(8.2),
            poster: "https://img/jf1.jpg".into(),
            played: true,
            ..Default::default()
        }],
        &[],
    )
    .unwrap();

    let mut cat = TrexCatalogue {
        categories: vec![("movie".into(), "c_sci".into(), "Sci-Fi".into(), "Sci-Fi".into())],
        ..Default::default()
    };
    for i in 1..=12 {
        cat.movies.push(TrexMovieRow {
            stream_id: 100 + i,
            title: format!("SciFi {i}"),
            norm: format!("scifi {i}"),
            mkey: format!("scifi {i}"),
            year: Some(2020),
            tmdb: Some(format!("{}", 72_000 + i)),
            rating: Some(7.5),
            icon: format!("https://img/sf_{i}.jpg"),
            pref: 0,
            categories: vec!["c_sci".into()],
            ..Default::default()
        });
    }
    s.replace_trex_catalogue(&cat).unwrap();
    s.mark_watched(ProfileId::DEFAULT, &ItemRef::jf(Kind::Movie, "jf1"), true)
        .unwrap();

    let fresh_profile = s.create_profile("FreshKid", 2).unwrap().id;
    let clients = plain_clients(None);
    let picks = discover::profile_picks(&s, &clients, fresh_profile, 100, &HashSet::new())
        .await
        .unwrap();
    assert!(picks.is_empty());
}

#[tokio::test]
async fn profile_picks_uses_local_genre_fallback_and_isolates_profiles() {
    let mut s = Store::open_in_memory().unwrap();
    s.replace_jellyfin_library(
        &[
            JellyfinItemRow {
                id: "jf_sci_seed".into(),
                kind: "movie".into(),
                title: "Sci-Fi Seed".into(),
                sort_name: "Sci-Fi Seed".into(),
                year: Some(2020),
                tmdb: Some("60001".into()),
                genres: "Sci-Fi".into(),
                rating: Some(8.2),
                poster: "https://img/jf_sci_seed.jpg".into(),
                ..Default::default()
            },
            JellyfinItemRow {
                id: "jf_sci_rec".into(),
                kind: "movie".into(),
                title: "Sci-Fi JF Rec".into(),
                sort_name: "Sci-Fi JF Rec".into(),
                year: Some(2021),
                tmdb: Some("60002".into()),
                genres: "Sci-Fi".into(),
                rating: Some(7.9),
                poster: "https://img/jf_sci_rec.jpg".into(),
                ..Default::default()
            },
            JellyfinItemRow {
                id: "jf_com_seed".into(),
                kind: "movie".into(),
                title: "Comedy Seed".into(),
                sort_name: "Comedy Seed".into(),
                year: Some(2019),
                tmdb: Some("60003".into()),
                genres: "Comedy".into(),
                rating: Some(7.8),
                poster: "https://img/jf_com_seed.jpg".into(),
                ..Default::default()
            },
        ],
        &[],
    )
    .unwrap();

    let mut cat = TrexCatalogue {
        categories: vec![
            ("movie".into(), "c_sci".into(), "Sci-Fi".into(), "Sci-Fi".into()),
            ("movie".into(), "c_com".into(), "Comedy".into(), "Comedy".into()),
        ],
        ..Default::default()
    };
    for i in 1..=14 {
        cat.movies.push(TrexMovieRow {
            stream_id: 100 + i,
            title: format!("SciFi Trex {i}"),
            norm: format!("scifi trex {i}"),
            mkey: format!("scifi trex {i}"),
            year: Some(2020),
            tmdb: Some(format!("{}", 61_000 + i)),
            rating: Some(7.4),
            icon: format!("https://img/sft_{i}.jpg"),
            pref: 0,
            categories: vec!["c_sci".into()],
            ..Default::default()
        });
    }
    // Low-rated and CAM Sci-Fi should be filtered out.
    cat.movies.push(TrexMovieRow {
        stream_id: 190,
        title: "SciFi Low".into(),
        norm: "scifi low".into(),
        mkey: "scifi low".into(),
        year: Some(2021),
        tmdb: Some("61900".into()),
        rating: Some(5.5),
        icon: "https://img/sft_low.jpg".into(),
        pref: 0,
        categories: vec!["c_sci".into()],
        ..Default::default()
    });
    cat.movies.push(TrexMovieRow {
        stream_id: 191,
        title: "SciFi CAM".into(),
        norm: "scifi cam".into(),
        mkey: "scifi cam".into(),
        year: Some(2024),
        tmdb: Some("61901".into()),
        rating: Some(7.5),
        icon: "https://img/sft_cam.jpg".into(),
        pref: 2,
        categories: vec!["c_sci".into()],
        ..Default::default()
    });
    for i in 1..=12 {
        cat.movies.push(TrexMovieRow {
            stream_id: 200 + i,
            title: format!("Comedy Trex {i}"),
            norm: format!("comedy trex {i}"),
            mkey: format!("comedy trex {i}"),
            year: Some(2021),
            tmdb: Some(format!("{}", 62_000 + i)),
            rating: Some(7.6),
            icon: format!("https://img/cmt_{i}.jpg"),
            pref: 0,
            categories: vec!["c_com".into()],
            ..Default::default()
        });
    }
    s.replace_trex_catalogue(&cat).unwrap();

    let p1 = ProfileId(1);
    let p2 = ProfileId(2);
    s.mark_watched(p1, &ItemRef::jf(Kind::Movie, "jf_sci_seed"), true)
        .unwrap();
    s.add_to_my_list(p1, &ItemRef::trex(Kind::Movie, "102"), 1_700_000_000)
        .unwrap();
    s.mark_watched(p2, &ItemRef::jf(Kind::Movie, "jf_com_seed"), true)
        .unwrap();

    let clients = plain_clients(None);
    let exclude = HashSet::from(["tmdb:61003".to_string()]);
    let picks1 = discover::profile_picks(&s, &clients, p1, 100, &exclude)
        .await
        .unwrap();

    assert!(picks1.len() == 8 || picks1.len() == 16);
    assert!(!picks1.contains(&ItemRef::jf(Kind::Movie, "jf_sci_seed")));
    assert!(!picks1.contains(&ItemRef::trex(Kind::Movie, "102")));
    assert!(!picks1.contains(&ItemRef::trex(Kind::Movie, "103")));
    assert!(!picks1.contains(&ItemRef::trex(Kind::Movie, "190")));
    assert!(!picks1.contains(&ItemRef::trex(Kind::Movie, "191")));
    for it in &picks1 {
        let is_scifi = it == &ItemRef::jf(Kind::Movie, "jf_sci_rec")
            || (it.source == Source::Trex
                && it.id.parse::<i64>().is_ok_and(|n| (101..=114).contains(&n)));
        assert!(is_scifi, "unexpected non-Sci-Fi item for p1: {it:?}");
    }

    // Record p1 impressions; p2 must remain isolated from both p1's watch history and impressions.
    let p1_keys: Vec<String> = picks1
        .iter()
        .map(|it| discover::item_keys(&s, it).0)
        .collect();
    s.record_impressions(100, p1.0, "profile_picks", &p1_keys)
        .unwrap();

    // On day 101, p1's unseen Sci-Fi candidates must move ahead of the 8 cooled items from day 100.
    let picks1_day101 = discover::profile_picks(&s, &clients, p1, 101, &exclude)
        .await
        .unwrap();
    assert_eq!(picks1_day101.len(), 8);
    let p1_set: HashSet<_> = picks1.iter().cloned().collect();
    assert!(
        picks1_day101[..5].iter().all(|it| !p1_set.contains(it)),
        "fresh Sci-Fi items should lead ahead of cooled day-100 items"
    );

    let picks2 = discover::profile_picks(&s, &clients, p2, 100, &HashSet::new())
        .await
        .unwrap();
    assert!(picks2.len() == 8 || picks2.len() == 16);
    assert!(!picks2.contains(&ItemRef::jf(Kind::Movie, "jf_com_seed")));
    for it in &picks2 {
        let is_comedy = it.source == Source::Trex
            && it.id.parse::<i64>().is_ok_and(|n| (201..=212).contains(&n));
        assert!(is_comedy, "unexpected non-Comedy item for p2: {it:?}");
    }
}

#[tokio::test]
async fn profile_picks_blends_cached_trakt_related() {
    let mut s = Store::open_in_memory().unwrap();
    s.replace_jellyfin_library(
        &[
            JellyfinItemRow {
                id: "jf_matrix".into(),
                kind: "movie".into(),
                title: "The Matrix".into(),
                sort_name: "Matrix".into(),
                year: Some(1999),
                imdb: Some("tt0133093".into()),
                tmdb: Some("603".into()),
                genres: "Sci-Fi".into(),
                rating: Some(8.7),
                poster: "https://img/matrix.jpg".into(),
                ..Default::default()
            },
            JellyfinItemRow {
                id: "jf_gits".into(),
                kind: "movie".into(),
                title: "Ghost in the Shell".into(),
                sort_name: "Ghost in the Shell".into(),
                year: Some(1995),
                imdb: Some("tt0113568".into()),
                tmdb: Some("9323".into()),
                genres: "Animation".into(),
                rating: Some(8.0),
                poster: "https://img/gits.jpg".into(),
                ..Default::default()
            },
            JellyfinItemRow {
                id: "jf_noposter_rel".into(),
                kind: "movie".into(),
                title: "No Poster Related".into(),
                sort_name: "No Poster Related".into(),
                year: Some(2002),
                imdb: Some("tt9900001".into()),
                tmdb: Some("9901".into()),
                genres: "Action".into(),
                rating: Some(8.0),
                poster: String::new(),
                ..Default::default()
            },
        ],
        &[],
    )
    .unwrap();

    let mut cat = TrexCatalogue {
        categories: vec![
            ("movie".into(), "c_sci".into(), "Sci-Fi".into(), "Sci-Fi".into()),
            ("movie".into(), "c_neo".into(), "Noir".into(), "Noir".into()),
        ],
        ..Default::default()
    };
    // Playable Trex related item whose category is NOT Sci-Fi (so only Trakt /related finds it).
    cat.movies.push(TrexMovieRow {
        stream_id: 301,
        title: "Dark City".into(),
        norm: "dark city".into(),
        mkey: "dark city".into(),
        year: Some(1998),
        tmdb: Some("2666".into()),
        rating: Some(7.6),
        icon: "https://img/dark_city.jpg".into(),
        pref: 0,
        categories: vec!["c_neo".into()],
        ..Default::default()
    });
    // Trakt-related Trex item with bogus rating >= 9.9 must be skipped.
    cat.movies.push(TrexMovieRow {
        stream_id: 302,
        title: "Bogus Rating Related".into(),
        norm: "bogus rating related".into(),
        mkey: "bogus rating related".into(),
        year: Some(2003),
        tmdb: Some("9902".into()),
        rating: Some(9.9),
        icon: "https://img/bogus_rel.jpg".into(),
        pref: 0,
        categories: vec!["c_neo".into()],
        ..Default::default()
    });
    for i in 1..=10 {
        cat.movies.push(TrexMovieRow {
            stream_id: 400 + i,
            title: format!("SciFi Local {i}"),
            norm: format!("scifi local {i}"),
            mkey: format!("scifi local {i}"),
            year: Some(2020),
            tmdb: Some(format!("{}", 85_000 + i)),
            rating: Some(7.5),
            icon: format!("https://img/sfl_{i}.jpg"),
            pref: 0,
            categories: vec!["c_sci".into()],
            ..Default::default()
        });
    }
    s.replace_trex_catalogue(&cat).unwrap();

    let p1 = ProfileId(1);
    s.mark_watched(p1, &ItemRef::jf(Kind::Movie, "jf_matrix"), true)
        .unwrap();

    // Seed trakt_cache with related:movie:tt0133093 (including empty-poster, bogus-rating, and unplayable items).
    let related = vec![
        TraktTitle {
            title: "No Poster Related".into(),
            year: Some(2002),
            ids: TraktIds {
                imdb: Some("tt9900001".into()),
                tmdb: Some(9901),
                ..Default::default()
            },
        },
        TraktTitle {
            title: "Bogus Rating Related".into(),
            year: Some(2003),
            ids: TraktIds {
                tmdb: Some(9902),
                ..Default::default()
            },
        },
        TraktTitle {
            title: "Dark City".into(),
            year: Some(1998),
            ids: TraktIds {
                imdb: Some("tt0118929".into()),
                tmdb: Some(2666),
                ..Default::default()
            },
        },
        TraktTitle {
            title: "Ghost in the Shell".into(),
            year: Some(1995),
            ids: TraktIds {
                imdb: Some("tt0113568".into()),
                tmdb: Some(9323),
                ..Default::default()
            },
        },
        TraktTitle {
            title: "Nowhere Film".into(),
            year: Some(2001),
            ids: TraktIds {
                tmdb: Some(999_999),
                ..Default::default()
            },
        },
    ];
    s.trakt_put(
        "related:movie:tt0133093",
        &serde_json::to_string(&related).unwrap(),
    )
    .unwrap();

    let picks_cached = discover::profile_picks(&s, &plain_clients(None), p1, 100, &HashSet::new())
        .await
        .unwrap();
    assert_eq!(picks_cached.len(), 8);
    assert_eq!(picks_cached[0], ItemRef::trex(Kind::Movie, "301"));
    assert_eq!(picks_cached[1], ItemRef::jf(Kind::Movie, "jf_gits"));
    assert!(!picks_cached.contains(&ItemRef::jf(Kind::Movie, "jf_noposter_rel")));
    assert!(!picks_cached.contains(&ItemRef::trex(Kind::Movie, "302")));

    // Also verify mock HTTP Trakt lookup via by_tmdb -> related when seed only has tmdb.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/search/tmdb/603"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {
                "type": "movie",
                "movie": {
                    "title": "The Matrix",
                    "year": 1999,
                    "ids": { "trakt": 481, "imdb": "tt0133093", "tmdb": 603 }
                }
            }
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/movies/481/related"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&related))
        .mount(&server)
        .await;

    let mut s2 = Store::open_in_memory().unwrap();
    let mut cat2 = cat;
    cat2.movies.push(TrexMovieRow {
        stream_id: 300,
        title: "The Matrix".into(),
        norm: "matrix".into(),
        mkey: "matrix".into(),
        year: Some(1999),
        tmdb: Some("603".into()),
        rating: Some(8.7),
        icon: "https://img/matrix.jpg".into(),
        pref: 0,
        categories: vec!["c_sci".into()],
        ..Default::default()
    });
    s2.replace_trex_catalogue(&cat2).unwrap();
    s2.replace_jellyfin_library(
        &[JellyfinItemRow {
            id: "jf_gits".into(),
            kind: "movie".into(),
            title: "Ghost in the Shell".into(),
            sort_name: "Ghost in the Shell".into(),
            year: Some(1995),
            imdb: Some("tt0113568".into()),
            tmdb: Some("9323".into()),
            genres: "Animation".into(),
            rating: Some(8.0),
            poster: "https://img/gits.jpg".into(),
            ..Default::default()
        }],
        &[],
    )
    .unwrap();
    // 50% progress on Trex movie (has tmdb "603", no imdb).
    assert!(s2
        .record_progress(p1, &ItemRef::trex(Kind::Movie, "300"), 1500, 3000)
        .unwrap());

    let dir = tempfile::tempdir().unwrap();
    let trakt = Trakt::with_base(
        reqwest::Client::new(),
        &TraktConfig {
            client_id: "cid".into(),
            ..Default::default()
        },
        dir.path().join("trakt.json"),
        &server.uri(),
    )
    .unwrap();
    let picks_http =
        discover::profile_picks(&s2, &plain_clients(Some(trakt)), p1, 100, &HashSet::new())
            .await
            .unwrap();
    assert_eq!(picks_http.len(), 8);
    assert_eq!(picks_http[0], ItemRef::trex(Kind::Movie, "301"));
    assert_eq!(picks_http[1], ItemRef::jf(Kind::Movie, "jf_gits"));
    assert!(s2.trakt_get("tmdb2trakt:movie:603").unwrap().is_some());
    assert!(s2.trakt_get("related:movie:481").unwrap().is_some());

    // Trakt HTTP 500 errors must be swallowed cleanly and fall back to local genre picks.
    let err_server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&err_server)
        .await;
    let mut s3 = Store::open_in_memory().unwrap();
    s3.replace_trex_catalogue(&cat2).unwrap();
    s3.mark_watched(p1, &ItemRef::trex(Kind::Movie, "300"), true)
        .unwrap();
    let bad_trakt = Trakt::with_base(
        reqwest::Client::new(),
        &TraktConfig {
            client_id: "cid".into(),
            ..Default::default()
        },
        dir.path().join("trakt_err.json"),
        &err_server.uri(),
    )
    .unwrap();
    let picks_fallback =
        discover::profile_picks(&s3, &plain_clients(Some(bad_trakt)), p1, 100, &HashSet::new())
            .await
            .unwrap();
    assert_eq!(picks_fallback.len(), 8);
}
