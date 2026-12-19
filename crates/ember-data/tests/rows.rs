//! Row-building SQL run directly (sync swallows nothing silently, but these must not error):
//! Trex New / top-recent, fresh Jellyfin additions, Trakt matching.

mod common;

use ember_data::clients::trakt::{TraktIds, TraktTitle};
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
