//! Row-building SQL run directly (sync swallows nothing silently, but these must not error):
//! Trex New / top-recent, fresh Jellyfin additions, Trakt matching.

mod common;

use ember_data::clients::trakt::{TraktIds, TraktTitle};
use ember_data::discover;
use ember_data::model::*;
use ember_data::rows;
use ember_data::store::write::*;
use ember_data::store::Store;
use std::collections::HashSet;

fn catalogue_store() -> Store {
    let mut s = Store::open_in_memory().unwrap();
    s.replace_trex_catalogue(&common::catalogue(400, 60))
        .unwrap();
    s
}

#[test]
fn trex_new_whole_rows_one_copy_no_cam_not_trending() {
    let s = catalogue_store();
    let new = rows::trex_new(&s, Kind::Movie, "", &[]).unwrap();
    assert_eq!(new.len(), 16);
    let trending = new[..3].to_vec();
    let again = rows::trex_new(&s, Kind::Movie, "", &trending).unwrap();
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
    let by_cat = rows::trex_new(&s, Kind::Movie, "m1", &[]).unwrap();
    assert_eq!(by_cat.len() % 8, 0);
    let shows = rows::trex_new(&s, Kind::Show, "", &[]).unwrap();
    assert_eq!(shows.len(), 16);
    let shows_cat = rows::trex_new(&s, Kind::Show, "s1", &[]).unwrap();
    assert_eq!(shows_cat.len() % 8, 0);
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
    let items: Vec<_> = resolved.iter().map(|r| r.item.clone()).collect();
    assert_eq!(
        items,
        vec![
            ItemRef::jf(Kind::Movie, "1"),
            ItemRef::trex(Kind::Movie, best.to_string())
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
