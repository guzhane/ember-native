//! Store behaviour: Trex search/dedupe/paging, Continue Watching merge, watch history and
//! Mark watched rules, My List, Jellyfin details, live TV.

use ember_data::model::*;
use ember_data::store::write::*;
use ember_data::store::Store;
use ember_data::text::{match_key, norm};

fn movie(
    id: i64,
    title: &str,
    year: i32,
    tmdb: Option<&str>,
    added: i64,
    pref: i64,
    cats: &[&str],
) -> TrexMovieRow {
    TrexMovieRow {
        stream_id: id,
        title: title.into(),
        norm: norm(title),
        mkey: match_key(title),
        year: Some(year),
        tmdb: tmdb.map(str::to_string),
        rating: Some(7.0),
        icon: format!("https://image.tmdb.org/t/p/original/{id}.jpg"),
        added,
        ext: "mkv".into(),
        name: title.into(),
        pref,
        categories: cats.iter().map(|c| c.to_string()).collect(),
    }
}

fn series(id: i64, title: &str, modified: i64) -> TrexSeriesRow {
    TrexSeriesRow {
        series_id: id,
        title: title.into(),
        norm: norm(title),
        mkey: match_key(title),
        year: Some(2020),
        tmdb: Some(format!("9{id}")),
        cover: format!("https://image.tmdb.org/t/p/w600_and_h900_bestv2/s{id}.jpg"),
        backdrop: "https://image.tmdb.org/t/p/original/bd.jpg".into(),
        last_modified: modified,
        name: title.into(),
        categories: vec!["s1".into()],
        ..Default::default()
    }
}

fn ep(id: &str, s: i32, e: i32) -> TrexEpisodeRow {
    TrexEpisodeRow {
        id: id.into(),
        season: s,
        episode: e,
        title: format!("Ep {e}"),
        duration_secs: 3000,
        ext: "mp4".into(),
        ..Default::default()
    }
}

fn store() -> Store {
    let mut s = Store::open_in_memory().unwrap();
    let cat = TrexCatalogue {
        categories: vec![
            (
                "movie".into(),
                "1".into(),
                "Action".into(),
                "|EN| ACTION".into(),
            ),
            ("movie".into(), "2".into(), "4K".into(), "|EN| 4K".into()),
            (
                "show".into(),
                "s1".into(),
                "Drama".into(),
                "|EN| DRAMA".into(),
            ),
        ],
        movies: vec![
            movie(1, "The Matrix", 1999, Some("603"), 100, 0, &["1"]),
            movie(2, "The Matrix", 1999, Some("603"), 300, 1, &["2"]), // 4K copy, newer
            movie(3, "Matrix Reloaded", 2003, Some("604"), 200, 0, &["1"]),
            movie(4, "Amélie", 2001, None, 50, 0, &["1"]),
            movie(5, "Cam Film", 2025, Some("999"), 400, 2, &["1"]),
        ],
        series: vec![series(10, "Dark", 500), series(11, "Darkwing Duck", 400)],
    };
    s.replace_trex_catalogue(&cat).unwrap();
    s.put_trex_details(
        "show",
        "10",
        &serde_json::json!({"plot": "Time travel."}),
        Some(&[ep("101", 1, 1), ep("102", 1, 2), ep("201", 2, 1)]),
    )
    .unwrap();
    s
}

fn ids(p: &Page<Card>) -> Vec<String> {
    p.items.iter().map(|c| c.item.id.clone()).collect()
}

#[test]
fn search_dedupes_unless_category_chosen() {
    let s = store();
    let mut q = TrexQuery::new(Kind::Movie);
    q.text = "matrix".into();
    let p = s.trex_search(&q).unwrap();
    // One copy of The Matrix (the non-4K one), newest first.
    assert_eq!(ids(&p), vec!["3", "1"]);
    assert_eq!(p.total, 2);
    q.category = Some("2".into());
    assert_eq!(ids(&s.trex_search(&q).unwrap()), vec!["2"]);
}

#[test]
fn search_is_substring_and_normalised() {
    let s = store();
    let mut q = TrexQuery::new(Kind::Movie);
    q.text = "AMEL".into();
    assert_eq!(ids(&s.trex_search(&q).unwrap()), vec!["4"]);
    q.text = "rix rel".into(); // mid-word substring across words
    assert_eq!(ids(&s.trex_search(&q).unwrap()), vec!["3"]);
    q.text = "ix".into(); // 1–2 characters: word prefixes only
    assert_eq!(s.trex_search(&q).unwrap().total, 0);
    q.text = "Ma".into();
    assert_eq!(ids(&s.trex_search(&q).unwrap()), vec!["3", "1"]);
    q.text = "\"OR -x*".into(); // query-language characters are plain text
    assert_eq!(s.trex_search(&q).unwrap().total, 0);
    let mut q = TrexQuery::new(Kind::Show);
    q.text = "dark".into();
    assert_eq!(s.trex_search(&q).unwrap().total, 2);
}

#[test]
fn search_pages_and_filters_by_year() {
    let s = store();
    let mut q = TrexQuery::new(Kind::Movie);
    q.limit = 2;
    let p1 = s.trex_search(&q).unwrap();
    q.offset = 2;
    let p2 = s.trex_search(&q).unwrap();
    assert_eq!(p1.total, 4);
    assert_eq!(ids(&p1), vec!["5", "3"]);
    assert_eq!(ids(&p2), vec!["1", "4"]);
    let mut q = TrexQuery::new(Kind::Movie);
    q.year = Some(2001);
    assert_eq!(ids(&s.trex_search(&q).unwrap()), vec!["4"]);
    q.year = None;
    q.sort = TrexSort::Rating;
    assert_eq!(
        s.trex_search(&q).unwrap().items.last().unwrap().item.id,
        "5",
        "CAM last"
    );
    assert_eq!(
        s.trex_years(Kind::Movie).unwrap(),
        vec![2025, 2003, 2001, 1999]
    );
    assert_eq!(s.trex_categories(Kind::Movie).unwrap()[0].name, "4K");
}

#[test]
fn posters_use_w185_on_walls() {
    let s = store();
    let p = s.trex_search(&TrexQuery::new(Kind::Movie)).unwrap();
    assert!(
        p.items.iter().all(|c| c.image.contains("/t/p/w185/")),
        "{:?}",
        p.items[0].image
    );
}

#[test]
fn browse_falls_back_to_newest_without_cam() {
    let s = store();
    let rows = s.trex_browse(Kind::Movie).unwrap();
    assert_eq!(rows[0].id, "trex_new");
    let got: Vec<_> = rows[0].items.iter().map(|c| c.item.id.as_str()).collect();
    assert_eq!(got, vec!["3", "1", "4"]);
}

#[test]
fn trex_history_rules() {
    let mut s = store();
    let m = ItemRef::trex(Kind::Movie, "3");
    assert!(
        !s.record_progress(&m, 10, 6000).unwrap(),
        "under 30 s is ignored"
    );
    assert!(s.record_progress(&m, 600, 6000).unwrap());
    let mut q = TrexQuery::new(Kind::Movie);
    q.text = "reloaded".into();
    let card = &s.trex_search(&q).unwrap().items[0];
    assert!(
        (card.progress - 0.1).abs() < 1e-6 && !card.watched,
        "search cards carry watch state"
    );
    let d = s.details(&m).unwrap().unwrap();
    assert_eq!((d.play_label.as_str(), d.resume_secs), ("Resume", 600));
    // watched keeps the position; unwatched brings it back in progress
    s.mark_watched(&m, true).unwrap();
    assert!(s.details(&m).unwrap().unwrap().watched);
    assert!(s.continue_watching().unwrap().is_empty());
    s.mark_watched(&m, false).unwrap();
    assert_eq!(s.continue_watching().unwrap()[0].item, m);
    // unwatched without a real position forgets the record
    let m4 = ItemRef::trex(Kind::Movie, "4");
    s.mark_watched(&m4, true).unwrap();
    s.mark_watched(&m4, false).unwrap();
    assert_eq!(s.details(&m4).unwrap().unwrap().play_label, "Play");
    // finishing (≥ 92 %) counts as watched
    s.record_progress(&m4, 5600, 6000).unwrap();
    assert!(s.details(&m4).unwrap().unwrap().watched);
}

#[test]
fn trex_show_next_episode_and_latest_only() {
    let mut s = store();
    let show = ItemRef::trex(Kind::Show, "10");
    let d = s.details(&show).unwrap().unwrap();
    assert_eq!(d.play_label, "Play S1 · E1");
    assert_eq!(d.seasons, vec![1, 2]);
    s.record_progress(&ItemRef::trex(Kind::Episode, "101"), 2900, 3000)
        .unwrap(); // finished
    let d = s.details(&show).unwrap().unwrap();
    assert_eq!(
        (d.play_label.as_str(), d.play.clone().unwrap().id.as_str()),
        ("Play S1 · E2", "102")
    );
    s.record_progress(&ItemRef::trex(Kind::Episode, "102"), 300, 3000)
        .unwrap();
    let d = s.details(&show).unwrap().unwrap();
    assert_eq!(d.play_label, "Resume S1 · E2");
    // Continue Watching shows the in-progress episode with the show title, once per show.
    let cw = s.continue_watching().unwrap();
    assert_eq!(cw.len(), 1);
    assert_eq!(
        (cw[0].title.as_str(), cw[0].sub.as_str()),
        ("Dark", "S1 · E2")
    );
    // finishing the last season's episode moves on across seasons
    s.record_progress(&ItemRef::trex(Kind::Episode, "102"), 3000, 3000)
        .unwrap();
    assert_eq!(s.continue_watching().unwrap()[0].sub, "S2 · E1");
    let eps = s.episodes(&show, 1).unwrap();
    assert!(
        eps.iter().all(|e| e.watched),
        "earlier episodes count as watched"
    );
}

fn jf_movie(id: &str, title: &str, pos: i64, played: bool, lp: i64) -> JellyfinItemRow {
    JellyfinItemRow {
        id: id.into(),
        kind: "movie".into(),
        title: title.into(),
        sort_name: title.into(),
        year: Some(2020),
        imdb: Some("tt1".into()),
        runtime_secs: 6000,
        played,
        position_secs: pos,
        last_played: lp,
        poster: format!("http://jf/Items/{id}/Images/Primary"),
        backdrop: format!("http://jf/Items/{id}/Images/Backdrop"),
        genres: "Drama, Crime".into(),
        ..Default::default()
    }
}

#[test]
fn continue_watching_merges_sources_by_recency() {
    let mut s = store();
    let show = JellyfinItemRow {
        id: "S".into(),
        kind: "show".into(),
        title: "Severance".into(),
        sort_name: "Severance".into(),
        ..Default::default()
    };
    let e = JellyfinEpisodeRow {
        id: "E2".into(),
        series_id: "S".into(),
        series_name: "Severance".into(),
        season: 1,
        episode: 2,
        runtime_secs: 3000,
        ..Default::default()
    };
    s.replace_jellyfin_library(&[jf_movie("M", "Heat", 1200, false, 0), show], &[e])
        .unwrap();
    s.set_jellyfin_continue(&[
        ("M".into(), "movie".into(), 100),
        ("E2".into(), "episode".into(), 4_000_000_000),
    ])
    .unwrap();
    s.record_progress(&ItemRef::trex(Kind::Movie, "3"), 600, 6000)
        .unwrap(); // updated = now
    let cw = s.continue_watching().unwrap();
    let got: Vec<_> = cw
        .iter()
        .map(|c| (c.title.as_str(), c.sub.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("Severance", "S1 · E2"),
            ("Matrix Reloaded", "1h 30m left"),
            ("Heat", "1h 20m left")
        ]
    );
    assert!((cw[2].progress - 0.2).abs() < 1e-6);
    let home = s.home().unwrap();
    assert_eq!(home.rows[0].kind, RowKind::Landscape);
}

#[test]
fn jellyfin_details_and_mark_watched() {
    let mut s = store();
    let show = JellyfinItemRow {
        id: "S".into(),
        kind: "show".into(),
        title: "Severance".into(),
        sort_name: "Severance".into(),
        year: Some(2022),
        ..Default::default()
    };
    let mk = |id: &str, e: i32, played: bool| JellyfinEpisodeRow {
        id: id.into(),
        series_id: "S".into(),
        series_name: "Severance".into(),
        season: 1,
        episode: e,
        played,
        last_played: if played { 10 } else { 0 },
        runtime_secs: 3000,
        fileinfo: "4K · Dolby Vision".into(),
        ..Default::default()
    };
    s.replace_jellyfin_library(
        &[jf_movie("M", "Heat", 1200, false, 0), show],
        &[mk("e1", 1, true), mk("e2", 2, false)],
    )
    .unwrap();
    let d = s.details(&ItemRef::jf(Kind::Show, "S")).unwrap().unwrap();
    assert_eq!(d.play_label, "Play S1 · E2");
    assert_eq!(d.meta, "2022 · 1 season");
    assert_eq!(d.fileinfo, "4K · Dolby Vision");
    let m = ItemRef::jf(Kind::Movie, "M");
    let d = s.details(&m).unwrap().unwrap();
    assert_eq!(
        (d.play_label.as_str(), d.meta.as_str()),
        ("Resume", "2020 · 1h 40m · Drama, Crime")
    );
    s.mark_watched(&m, true).unwrap();
    let d = s.details(&m).unwrap().unwrap();
    assert!(d.watched && d.play_label == "Play");
    let wall = s.jellyfin_wall(Kind::Movie, WallSort::Title).unwrap();
    assert!(wall[0].watched);
}

#[test]
fn my_list_toggles_and_survives_catalogue_loss() {
    let mut s = store();
    let m = ItemRef::trex(Kind::Movie, "3");
    assert!(s.toggle_my_list(&m).unwrap());
    assert!(s.details(&m).unwrap().unwrap().in_my_list);
    s.replace_trex_catalogue(&TrexCatalogue {
        movies: vec![movie(7, "Other", 2000, None, 1, 0, &[])],
        ..Default::default()
    })
    .unwrap();
    let list = s.my_list().unwrap();
    assert_eq!(
        list[0].title, "Matrix Reloaded",
        "saved copy when the catalogue drops it"
    );
    assert!(!s.toggle_my_list(&m).unwrap());
    assert!(s.my_list().unwrap().is_empty());
}

#[test]
fn home_rows_follow_the_kodi_order() {
    let mut s = store();
    s.set_home_row(
        "spotlight",
        &[
            ItemRef::trex(Kind::Movie, "1"),
            ItemRef::trex(Kind::Show, "10"),
        ],
    )
    .unwrap();
    s.set_home_row("trex_movie_trend", &[ItemRef::trex(Kind::Movie, "3")])
        .unwrap();
    s.set_home_row("trex_show_trend", &[ItemRef::trex(Kind::Show, "10")])
        .unwrap();
    s.set_home_row(
        "trex_movie_new",
        &[
            ItemRef::trex(Kind::Movie, "4"),
            ItemRef::trex(Kind::Movie, "1"),
        ],
    )
    .unwrap();
    s.set_home_row("because", &[ItemRef::trex(Kind::Movie, "3")])
        .unwrap(); // a row left by an older build: never shown
    s.record_progress(&ItemRef::trex(Kind::Movie, "1"), 600, 6000)
        .unwrap();
    s.toggle_my_list(&ItemRef::trex(Kind::Movie, "4")).unwrap();
    let home = s.home().unwrap();
    assert_eq!(home.spotlight.len(), 2);
    assert_eq!(home.spotlight[1].meta, "2020 · 2 seasons");
    let rows: Vec<(&str, &str, usize)> = home
        .rows
        .iter()
        .map(|r| (r.id, r.title.as_str(), r.items.len()))
        .collect();
    // New shows: nothing computed, so the newest-titles fallback fills it.
    let new_shows = home.rows.iter().find(|r| r.id == "trex_show_new");
    assert_eq!(
        rows[..5],
        [
            ("my_list", "My List", 1),
            ("continue", "Continue watching", 1),
            ("trex_movie_trend", "Trending movies", 1),
            ("trex_show_trend", "Trending shows", 1),
            ("trex_movie_new", "New movies", 2),
        ]
    );
    assert_eq!(rows.len(), 5 + new_shows.is_some() as usize);
    assert!(home.rows.iter().all(|r| r.id != "because"));
    let trend = &home.rows[2];
    assert_eq!(trend.kind, RowKind::Poster);
    assert_eq!(trend.items[0].item, ItemRef::trex(Kind::Movie, "3"));
}

#[test]
fn live_tv_groups_favourites_and_picons() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("skysportsf1.png"), b"png").unwrap();
    let mut s = Store::open_in_memory().unwrap().with_picon_dir(dir.path());
    let ch = |id: i64, name: &str, g: &str, icon: &str| LiveChannelRow {
        stream_id: id,
        name: name.into(),
        num: id,
        icon: icon.into(),
        group_id: g.into(),
        epg_id: String::new(),
    };
    s.replace_live(
        &[("1".into(), "Sports".into()), ("2".into(), "News".into())],
        &[
            ch(1, "Sky Sports F1 HD", "1", "a"),
            ch(2, "Sky Sports F1 SD", "1", "b"),
            ch(3, "Eurosport", "1", "c"),
            ch(4, "BBC News", "2", ""),
        ],
    )
    .unwrap();
    let missing = s
        .set_live_favourites_by_name(&["Sky Sports F1".into(), "Nope".into()])
        .unwrap();
    assert_eq!(missing, vec!["Nope"]);
    let fav = s.live_favourites().unwrap();
    assert_eq!(fav[0].stream_id, 1);
    assert!(fav[0]
        .picon
        .as_deref()
        .unwrap()
        .ends_with("skysportsf1.png"));
    let groups = s.live_groups().unwrap();
    assert_eq!(groups[0].count, 3);
    assert_eq!(groups[0].logos.len(), 2, "one logo per distinct channel");
    assert_eq!(s.live_channels("2").unwrap()[0].name, "BBC News");
}

#[test]
fn play_targets() {
    let mut s = store();
    s.record_progress(&ItemRef::trex(Kind::Episode, "101"), 100, 3000)
        .unwrap();
    let t = s
        .play_target(&ItemRef::trex(Kind::Show, "10"))
        .unwrap()
        .unwrap();
    assert_eq!(
        (t.item.id.as_str(), t.ext.as_str(), t.resume_secs),
        ("101", "mp4", 100)
    );
    assert_eq!(t.title, "Dark S1 · E1");
}

#[test]
fn favourites_prefer_exact_provider_names() {
    // Shaped after the real provider: the same channel in several countries and qualities.
    let mut s = Store::open_in_memory().unwrap();
    let ch = |id: i64, name: &str| LiveChannelRow {
        stream_id: id,
        name: name.into(),
        num: id,
        icon: String::new(),
        group_id: "1".into(),
        epg_id: String::new(),
    };
    s.replace_live(
        &[("1".into(), "Sports".into())],
        &[
            ch(1, "UK| BEIN SPORTS 1 HD"),
            ch(2, "TR| BEIN SPORTS 1"),
            ch(3, "TR| TRT 1 4K"),
            ch(4, "TR| TRT 1 HD"),
            ch(5, "TR| BEIN SPORTS 5\u{a0}+ FHD"),
            ch(6, "TR| TABII SPORT 1 ᴿᴬᵂ"),
        ],
    )
    .unwrap();
    let names: Vec<String> = [
        "TR| BEIN SPORTS 1",
        "TRT 1 HD",
        "tr| bein sports 5 + fhd",
        "TABII SPORT 1",
        "Missing One",
    ]
    .map(String::from)
    .to_vec();
    let missing = s.set_live_favourites_by_name(&names).unwrap();
    assert_eq!(missing, vec!["Missing One"]);
    let got: Vec<i64> = s
        .live_favourites()
        .unwrap()
        .iter()
        .map(|c| c.stream_id)
        .collect();
    // exact name; country prefix dropped (HD, not the 4K twin); NBSP/case normalised; loose key.
    assert_eq!(got, vec![2, 4, 5, 6]);
}
