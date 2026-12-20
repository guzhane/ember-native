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
    let p = s.trex_search(ProfileId::DEFAULT, &q).unwrap();
    // One copy of The Matrix (the non-4K one), newest first.
    assert_eq!(ids(&p), vec!["3", "1"]);
    assert_eq!(p.total, 2);
    q.category = Some("2".into());
    assert_eq!(
        ids(&s.trex_search(ProfileId::DEFAULT, &q).unwrap()),
        vec!["2"]
    );
}

#[test]
fn search_is_substring_and_normalised() {
    let s = store();
    let mut q = TrexQuery::new(Kind::Movie);
    q.text = "AMEL".into();
    assert_eq!(
        ids(&s.trex_search(ProfileId::DEFAULT, &q).unwrap()),
        vec!["4"]
    );
    q.text = "rix rel".into(); // mid-word substring across words
    assert_eq!(
        ids(&s.trex_search(ProfileId::DEFAULT, &q).unwrap()),
        vec!["3"]
    );
    q.text = "ix".into(); // 1–2 characters: word prefixes only
    assert_eq!(s.trex_search(ProfileId::DEFAULT, &q).unwrap().total, 0);
    q.text = "Ma".into();
    assert_eq!(
        ids(&s.trex_search(ProfileId::DEFAULT, &q).unwrap()),
        vec!["3", "1"]
    );
    q.text = "\"OR -x*".into(); // query-language characters are plain text
    assert_eq!(s.trex_search(ProfileId::DEFAULT, &q).unwrap().total, 0);
    let mut q = TrexQuery::new(Kind::Show);
    q.text = "dark".into();
    assert_eq!(s.trex_search(ProfileId::DEFAULT, &q).unwrap().total, 2);
}

#[test]
fn search_pages_and_filters_by_year() {
    let s = store();
    let mut q = TrexQuery::new(Kind::Movie);
    q.limit = 2;
    let p1 = s.trex_search(ProfileId::DEFAULT, &q).unwrap();
    q.offset = 2;
    let p2 = s.trex_search(ProfileId::DEFAULT, &q).unwrap();
    assert_eq!(p1.total, 4);
    assert_eq!(ids(&p1), vec!["5", "3"]);
    assert_eq!(ids(&p2), vec!["1", "4"]);
    let mut q = TrexQuery::new(Kind::Movie);
    q.year = Some(2001);
    assert_eq!(
        ids(&s.trex_search(ProfileId::DEFAULT, &q).unwrap()),
        vec!["4"]
    );
    q.year = None;
    q.sort = TrexSort::Rating;
    assert_eq!(
        s.trex_search(ProfileId::DEFAULT, &q)
            .unwrap()
            .items
            .last()
            .unwrap()
            .item
            .id,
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
    let p = s
        .trex_search(ProfileId::DEFAULT, &TrexQuery::new(Kind::Movie))
        .unwrap();
    assert!(
        p.items.iter().all(|c| c.image.contains("/t/p/w185/")),
        "{:?}",
        p.items[0].image
    );
}

#[test]
fn browse_falls_back_to_newest_without_cam() {
    let s = store();
    let rows = s.trex_browse(ProfileId::DEFAULT, Kind::Movie).unwrap();
    assert_eq!(rows[0].id, "trex_new");
    let got: Vec<_> = rows[0].items.iter().map(|c| c.item.id.as_str()).collect();
    assert_eq!(got, vec!["3", "1", "4"]);
}

#[test]
fn trex_history_rules() {
    let mut s = store();
    let m = ItemRef::trex(Kind::Movie, "3");
    assert!(
        !s.record_progress(ProfileId::DEFAULT, &m, 10, 6000).unwrap(),
        "under 30 s is ignored"
    );
    assert!(s
        .record_progress(ProfileId::DEFAULT, &m, 600, 6000)
        .unwrap());
    let mut q = TrexQuery::new(Kind::Movie);
    q.text = "reloaded".into();
    let card = &s.trex_search(ProfileId::DEFAULT, &q).unwrap().items[0];
    assert!(
        (card.progress - 0.1).abs() < 1e-6 && !card.watched,
        "search cards carry watch state"
    );
    let d = s.details(ProfileId::DEFAULT, &m).unwrap().unwrap();
    assert_eq!((d.play_label.as_str(), d.resume_secs), ("Resume", 600));
    // watched keeps the position; unwatched brings it back in progress
    s.mark_watched(ProfileId::DEFAULT, &m, true).unwrap();
    assert!(s.details(ProfileId::DEFAULT, &m).unwrap().unwrap().watched);
    assert!(s.continue_watching(ProfileId::DEFAULT).unwrap().is_empty());
    s.mark_watched(ProfileId::DEFAULT, &m, false).unwrap();
    assert_eq!(s.continue_watching(ProfileId::DEFAULT).unwrap()[0].item, m);
    // unwatched without a real position forgets the record
    let m4 = ItemRef::trex(Kind::Movie, "4");
    s.mark_watched(ProfileId::DEFAULT, &m4, true).unwrap();
    s.mark_watched(ProfileId::DEFAULT, &m4, false).unwrap();
    assert_eq!(
        s.details(ProfileId::DEFAULT, &m4)
            .unwrap()
            .unwrap()
            .play_label,
        "Play"
    );
    // finishing (≥ 92 %) counts as watched
    s.record_progress(ProfileId::DEFAULT, &m4, 5600, 6000)
        .unwrap();
    assert!(s.details(ProfileId::DEFAULT, &m4).unwrap().unwrap().watched);
}

#[test]
fn trex_show_next_episode_and_latest_only() {
    let mut s = store();
    let show = ItemRef::trex(Kind::Show, "10");
    let d = s.details(ProfileId::DEFAULT, &show).unwrap().unwrap();
    assert_eq!(d.play_label, "Play S1 · E1");
    assert_eq!(d.seasons, vec![1, 2]);
    s.record_progress(
        ProfileId::DEFAULT,
        &ItemRef::trex(Kind::Episode, "101"),
        2900,
        3000,
    )
    .unwrap(); // finished
    let d = s.details(ProfileId::DEFAULT, &show).unwrap().unwrap();
    assert_eq!(
        (d.play_label.as_str(), d.play.clone().unwrap().id.as_str()),
        ("Play S1 · E2", "102")
    );
    s.record_progress(
        ProfileId::DEFAULT,
        &ItemRef::trex(Kind::Episode, "102"),
        300,
        3000,
    )
    .unwrap();
    let d = s.details(ProfileId::DEFAULT, &show).unwrap().unwrap();
    assert_eq!(d.play_label, "Resume S1 · E2");
    // Continue Watching shows the in-progress episode with the show title, once per show.
    let cw = s.continue_watching(ProfileId::DEFAULT).unwrap();
    assert_eq!(cw.len(), 1);
    assert_eq!(
        (cw[0].title.as_str(), cw[0].sub.as_str()),
        ("Dark", "S1 · E2")
    );
    // finishing the last season's episode moves on across seasons
    s.record_progress(
        ProfileId::DEFAULT,
        &ItemRef::trex(Kind::Episode, "102"),
        3000,
        3000,
    )
    .unwrap();
    assert_eq!(
        s.continue_watching(ProfileId::DEFAULT).unwrap()[0].sub,
        "S2 · E1"
    );
    let eps = s.episodes(ProfileId::DEFAULT, &show, 1).unwrap();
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

fn severance(eps: &[(&str, i32, i32)]) -> (JellyfinItemRow, Vec<JellyfinEpisodeRow>) {
    let show = JellyfinItemRow {
        id: "S".into(),
        kind: "show".into(),
        title: "Severance".into(),
        sort_name: "Severance".into(),
        year: Some(2022),
        ..Default::default()
    };
    let eps = eps
        .iter()
        .map(|(id, s, e)| JellyfinEpisodeRow {
            id: (*id).into(),
            series_id: "S".into(),
            series_name: "Severance".into(),
            season: *s,
            episode: *e,
            title: format!("Episode {e}"),
            runtime_secs: 3000,
            fileinfo: "4K · Dolby Vision".into(),
            ..Default::default()
        })
        .collect();
    (show, eps)
}

#[test]
fn continue_watching_merges_sources() {
    let mut s = store();
    let (show, eps) = severance(&[("E1", 1, 1), ("E2", 1, 2)]);
    s.replace_jellyfin_library(&[jf_movie("M", "Heat", 1200, false, 0), show], &eps)
        .unwrap();
    // Jellyfin's own Continue Watching is not read any more.
    s.set_jellyfin_continue(&[("M".into(), "movie".into(), 100)])
        .unwrap();
    assert!(s.continue_watching(ProfileId::DEFAULT).unwrap().is_empty());
    let p = ProfileId::DEFAULT;
    s.record_progress(p, &ItemRef::jf(Kind::Movie, "M"), 1200, 6000)
        .unwrap();
    s.record_progress(p, &ItemRef::jf(Kind::Episode, "E1"), 2900, 3000)
        .unwrap(); // finished: next episode
    s.record_progress(p, &ItemRef::trex(Kind::Movie, "3"), 600, 6000)
        .unwrap();
    let cw = s.continue_watching(p).unwrap();
    let mut got: Vec<_> = cw
        .iter()
        .map(|c| (c.title.as_str(), c.sub.as_str()))
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec![
            ("Heat", "1h 20m left"),
            ("Matrix Reloaded", "1h 30m left"),
            ("Severance", "S1 · E2"),
        ]
    );
    let heat = cw.iter().find(|c| c.title == "Heat").unwrap();
    assert!((heat.progress - 0.2).abs() < 1e-6);
    let home = s.home(p).unwrap();
    assert_eq!(home.rows[0].kind, RowKind::Landscape);
}

#[test]
fn jellyfin_details_and_mark_watched() {
    let mut s = store();
    let (show, mut eps) = severance(&[("e1", 1, 1), ("e2", 1, 2)]);
    eps[0].played = true; // Jellyfin's flag: ignored
    s.replace_jellyfin_library(&[jf_movie("M", "Heat", 1200, false, 0), show], &eps)
        .unwrap();
    let p = ProfileId::DEFAULT;
    let sh = ItemRef::jf(Kind::Show, "S");
    let d = s.details(p, &sh).unwrap().unwrap();
    assert_eq!(d.play_label, "Play S1 · E1");
    assert_eq!(d.meta, "2022 · 1 season");
    assert_eq!(d.fileinfo, "4K · Dolby Vision");
    s.mark_watched(p, &ItemRef::jf(Kind::Episode, "e1"), true)
        .unwrap();
    assert_eq!(
        s.details(p, &sh).unwrap().unwrap().play_label,
        "Play S1 · E2"
    );
    let m = ItemRef::jf(Kind::Movie, "M");
    let d = s.details(p, &m).unwrap().unwrap();
    assert_eq!(
        (d.play_label.as_str(), d.meta.as_str()),
        ("Play", "2020 · 1h 40m · Drama, Crime")
    );
    s.record_progress(p, &m, 1200, 6000).unwrap();
    assert_eq!(s.details(p, &m).unwrap().unwrap().play_label, "Resume");
    s.mark_watched(p, &m, true).unwrap();
    let d = s.details(p, &m).unwrap().unwrap();
    assert!(d.watched && d.play_label == "Play");
    let wall = s.jellyfin_wall(p, Kind::Movie, WallSort::Title).unwrap();
    assert!(wall[0].watched);
    // Unwatched brings the position back (Ember's rule, as for Trex).
    s.mark_watched(p, &m, false).unwrap();
    let d = s.details(p, &m).unwrap().unwrap();
    assert_eq!((d.watched, d.resume_secs), (false, 1200));
}

#[test]
fn jellyfin_episodes_keep_their_own_records() {
    let mut s = store();
    let (show, eps) = severance(&[("x0", 0, 1), ("a1", 1, 1), ("a2", 1, 2), ("b1", 2, 1)]);
    s.replace_jellyfin_library(&[show], &eps).unwrap();
    let p = ProfileId::DEFAULT;
    let sh = ItemRef::jf(Kind::Show, "S");
    let ep = |id: &str| ItemRef::jf(Kind::Episode, id);
    // Out of order: S2E1 watched, S1E1 in progress. No sibling delete for Jellyfin.
    s.mark_watched(p, &ep("b1"), true).unwrap();
    s.record_progress(p, &ep("a1"), 600, 3000).unwrap();
    let e1 = s.episodes(p, &sh, 1).unwrap();
    assert_eq!(
        e1.iter()
            .map(|e| (e.item.id.as_str(), e.watched, e.resume_secs))
            .collect::<Vec<_>>(),
        vec![("a1", false, 600), ("a2", false, 0)]
    );
    assert!(s.episodes(p, &sh, 2).unwrap()[0].watched);
    let t = s.play_target(p, &ep("a1")).unwrap().unwrap();
    assert_eq!(
        (t.resume_secs, t.title.as_str()),
        (600, "Severance S1 · E1")
    );
    let d = s.details(p, &ep("a1")).unwrap().unwrap();
    assert_eq!((d.play_label.as_str(), d.resume_secs), ("Resume", 600));
    assert!(s.details(p, &ep("b1")).unwrap().unwrap().watched);
    assert!(!s.card(p, &sh).unwrap().unwrap().watched);
    // Show watched: every regular episode finished (positions kept for "unwatched").
    s.mark_watched(p, &sh, true).unwrap();
    assert!(s.details(p, &sh).unwrap().unwrap().watched);
    assert!(s.card(p, &sh).unwrap().unwrap().watched);
    assert!(s.jellyfin_wall(p, Kind::Show, WallSort::Title).unwrap()[0].watched);
    assert!(s.episodes(p, &sh, 1).unwrap().iter().all(|e| e.watched));
    assert!(
        s.continue_watching(p).unwrap().is_empty(),
        "nothing left to continue"
    );
    // Show unwatched: the show's history is gone.
    s.mark_watched(p, &sh, false).unwrap();
    let d = s.details(p, &sh).unwrap().unwrap();
    assert!(!d.watched);
    assert_eq!(d.play_label, "Play S1 · E1");
    assert!(s.episodes(p, &sh, 2).unwrap().iter().all(|e| !e.watched));
    assert!(s.continue_watching(p).unwrap().is_empty());
    // Episode unwatched without a real position forgets it.
    s.mark_watched(p, &ep("a2"), true).unwrap();
    s.mark_watched(p, &ep("a2"), false).unwrap();
    assert!(!s.episodes(p, &sh, 1).unwrap()[1].watched);
}

#[test]
fn profiles_do_not_share_watch_state_or_my_list() {
    let mut s = store();
    let (show, eps) = severance(&[("E1", 1, 1), ("E2", 1, 2)]);
    s.replace_jellyfin_library(&[jf_movie("M", "Heat", 0, false, 0), show], &eps)
        .unwrap();
    let home = ProfileId::DEFAULT;
    let kids = s.create_profile("Kids", 3).unwrap().id;
    let tm = ItemRef::trex(Kind::Movie, "3");
    let jm = ItemRef::jf(Kind::Movie, "M");
    s.record_progress(home, &tm, 600, 6000).unwrap();
    s.record_progress(home, &jm, 600, 6000).unwrap();
    s.record_progress(home, &ItemRef::trex(Kind::Episode, "101"), 300, 3000)
        .unwrap();
    s.mark_watched(home, &ItemRef::jf(Kind::Episode, "E1"), true)
        .unwrap();
    s.toggle_my_list(home, &tm).unwrap();
    assert_eq!(s.continue_watching(home).unwrap().len(), 4);
    assert!(s.continue_watching(kids).unwrap().is_empty());
    assert!(s.my_list(kids).unwrap().is_empty());
    assert!(!s.in_my_list(kids, &tm).unwrap());
    assert!(!s.details(kids, &tm).unwrap().unwrap().in_my_list);
    assert_eq!(s.details(kids, &tm).unwrap().unwrap().play_label, "Play");
    assert_eq!(s.details(kids, &jm).unwrap().unwrap().play_label, "Play");
    assert_eq!(
        s.details(kids, &ItemRef::trex(Kind::Show, "10"))
            .unwrap()
            .unwrap()
            .play_label,
        "Play S1 · E1"
    );
    assert_eq!(
        s.details(kids, &ItemRef::jf(Kind::Show, "S"))
            .unwrap()
            .unwrap()
            .play_label,
        "Play S1 · E1"
    );
    let mut q = TrexQuery::new(Kind::Movie);
    q.text = "reloaded".into();
    assert!(s.trex_search(home, &q).unwrap().items[0].progress > 0.0);
    assert_eq!(s.trex_search(kids, &q).unwrap().items[0].progress, 0.0);
    assert_eq!(
        s.play_target(kids, &ItemRef::trex(Kind::Show, "10"))
            .unwrap()
            .unwrap()
            .resume_secs,
        0
    );
    let kh = s.home(kids).unwrap();
    assert!(kh
        .rows
        .iter()
        .all(|r| r.id != "my_list" && r.id != "continue"));
    // Kids' own writes stay theirs; marking the same item doesn't touch Home's record.
    s.toggle_my_list(kids, &jm).unwrap();
    s.mark_watched(kids, &tm, true).unwrap();
    // Trex keeps the latest episode per show, but only within a profile.
    s.record_progress(kids, &ItemRef::trex(Kind::Episode, "102"), 300, 3000)
        .unwrap();
    let dark = ItemRef::trex(Kind::Show, "10");
    assert_eq!(
        s.details(home, &dark).unwrap().unwrap().play_label,
        "Resume S1 · E1"
    );
    assert_eq!(
        s.details(kids, &dark).unwrap().unwrap().play_label,
        "Resume S1 · E2"
    );
    s.mark_watched(kids, &ItemRef::trex(Kind::Episode, "201"), true)
        .unwrap();
    assert_eq!(
        s.details(home, &dark).unwrap().unwrap().play_label,
        "Resume S1 · E1"
    );
    assert_eq!(s.my_list(kids).unwrap()[0].item, jm);
    assert_eq!(s.my_list(home).unwrap()[0].item, tm);
    assert!(!s.details(home, &tm).unwrap().unwrap().watched);
    // Deleting Kids leaves Home alone.
    s.delete_profile(kids).unwrap();
    assert_eq!(s.continue_watching(home).unwrap().len(), 4);
    assert_eq!(s.my_list(home).unwrap().len(), 1);
}

#[test]
fn mark_finished_ignores_the_threshold() {
    let mut s = store();
    let (show, eps) = severance(&[("E1", 1, 1), ("E2", 1, 2)]);
    s.replace_jellyfin_library(&[show], &eps).unwrap();
    let p = ProfileId::DEFAULT;
    // Trex: 50 % through S1E1, autoplay moves on.
    let t1 = ItemRef::trex(Kind::Episode, "101");
    s.record_progress(p, &t1, 1500, 3000).unwrap();
    s.mark_finished(p, &t1).unwrap();
    let cw = s.continue_watching(p).unwrap();
    assert_eq!(
        (cw[0].title.as_str(), cw[0].sub.as_str()),
        ("Dark", "S1 · E2")
    );
    // Jellyfin, never recorded before.
    s.mark_finished(p, &ItemRef::jf(Kind::Episode, "E1"))
        .unwrap();
    let sh = ItemRef::jf(Kind::Show, "S");
    assert!(s.episodes(p, &sh, 1).unwrap()[0].watched);
    assert_eq!(
        s.details(p, &sh).unwrap().unwrap().play_label,
        "Play S1 · E2"
    );
    // Movies too; shows are ignored.
    let m = ItemRef::trex(Kind::Movie, "1");
    s.record_progress(p, &m, 600, 6000).unwrap();
    s.mark_finished(p, &m).unwrap();
    assert!(s.details(p, &m).unwrap().unwrap().watched);
    s.mark_finished(p, &ItemRef::trex(Kind::Show, "11"))
        .unwrap();
}

#[test]
fn next_episode_for_both_sources() {
    let mut s = store();
    let (show, mut eps) = severance(&[("x0", 0, 1), ("a1", 1, 1), ("a2", 1, 2), ("b1", 2, 1)]);
    eps[1].thumb = "http://jf/Items/a1/Images/Primary".into();
    eps[2].thumb = "http://jf/Items/a2/Images/Primary".into();
    let mut show = show;
    show.backdrop = "http://jf/Items/S/Images/Backdrop".into();
    s.replace_jellyfin_library(&[show, jf_movie("M", "Heat", 0, false, 0)], &eps)
        .unwrap();
    let next = |s: &Store, r: ItemRef| s.next_episode(&r).unwrap();
    let n = next(&s, ItemRef::jf(Kind::Episode, "a1")).unwrap();
    assert_eq!(
        n,
        NextEpisode {
            item: ItemRef::jf(Kind::Episode, "a2"),
            show_title: "Severance".into(),
            season: 1,
            episode: 2,
            title: "Episode 2".into(),
            thumb: Some("http://jf/Items/a2/Images/Primary".into()),
        }
    );
    // season rollover; the thumb falls back to the show's backdrop
    let n = next(&s, ItemRef::jf(Kind::Episode, "a2")).unwrap();
    assert_eq!((n.item.id.as_str(), n.season, n.episode), ("b1", 2, 1));
    assert_eq!(
        n.thumb.as_deref(),
        Some("http://jf/Items/S/Images/Backdrop")
    );
    assert!(
        next(&s, ItemRef::jf(Kind::Episode, "b1")).is_none(),
        "last episode"
    );
    assert!(next(&s, ItemRef::jf(Kind::Show, "S")).is_none());
    assert!(next(&s, ItemRef::jf(Kind::Movie, "M")).is_none());
    assert!(next(&s, ItemRef::jf(Kind::Episode, "nope")).is_none());
    // Trex: 101 (S1E1) → 102 (S1E2) → 201 (S2E1) → end
    let n = next(&s, ItemRef::trex(Kind::Episode, "101")).unwrap();
    assert_eq!(
        (
            n.item,
            n.show_title.as_str(),
            n.season,
            n.episode,
            n.title.as_str()
        ),
        (ItemRef::trex(Kind::Episode, "102"), "Dark", 1, 2, "Ep 2")
    );
    assert!(
        n.thumb.as_deref().unwrap().contains("/t/p/w780/bd.jpg"),
        "{:?}",
        n.thumb
    );
    let n = next(&s, ItemRef::trex(Kind::Episode, "102")).unwrap();
    assert_eq!((n.item.id.as_str(), n.season, n.episode), ("201", 2, 1));
    assert!(next(&s, ItemRef::trex(Kind::Episode, "201")).is_none());
    assert!(next(&s, ItemRef::trex(Kind::Movie, "1")).is_none());
}

#[test]
fn my_list_toggles_and_survives_catalogue_loss() {
    let mut s = store();
    let m = ItemRef::trex(Kind::Movie, "3");
    assert!(s.toggle_my_list(ProfileId::DEFAULT, &m).unwrap());
    assert!(
        s.details(ProfileId::DEFAULT, &m)
            .unwrap()
            .unwrap()
            .in_my_list
    );
    s.replace_trex_catalogue(&TrexCatalogue {
        movies: vec![movie(7, "Other", 2000, None, 1, 0, &[])],
        ..Default::default()
    })
    .unwrap();
    let list = s.my_list(ProfileId::DEFAULT).unwrap();
    assert_eq!(
        list[0].title, "Matrix Reloaded",
        "saved copy when the catalogue drops it"
    );
    assert!(!s.toggle_my_list(ProfileId::DEFAULT, &m).unwrap());
    assert!(s.my_list(ProfileId::DEFAULT).unwrap().is_empty());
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
    s.set_home_row("trex_show_trend", &[ItemRef::trex(Kind::Show, "11")])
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
    s.record_progress(
        ProfileId::DEFAULT,
        &ItemRef::trex(Kind::Movie, "1"),
        600,
        6000,
    )
    .unwrap();
    s.toggle_my_list(ProfileId::DEFAULT, &ItemRef::trex(Kind::Movie, "4"))
        .unwrap();
    let home = s.home(ProfileId::DEFAULT).unwrap();
    assert_eq!(home.spotlight.len(), 2);
    assert_eq!(home.spotlight[1].meta, "2020 · 2 seasons");
    let rows: Vec<(&str, &str, usize)> = home
        .rows
        .iter()
        .map(|r| (r.id, r.title.as_str(), r.items.len()))
        .collect();
    // New shows: nothing computed, so the newest-titles fallback fills it (10 is in spotlight, so 11 survives).
    let new_shows = home.rows.iter().find(|r| r.id == "trex_show_new");
    assert_eq!(
        rows[..5],
        [
            ("my_list", "My List", 1),
            ("continue", "Continue watching", 1),
            ("trex_movie_trend", "Trending movies", 1),
            ("trex_show_trend", "Trending shows", 1),
            ("trex_movie_new", "New movies", 1),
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
    s.record_progress(
        ProfileId::DEFAULT,
        &ItemRef::trex(Kind::Episode, "101"),
        100,
        3000,
    )
    .unwrap();
    let t = s
        .play_target(ProfileId::DEFAULT, &ItemRef::trex(Kind::Show, "10"))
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

#[test]
fn impressions_record_query_and_prune() {
    let mut s = Store::open_in_memory().unwrap();
    s.record_impressions(100, 0, "discovery", &["t:10".into(), "t:20".into()])
        .unwrap();
    s.record_impressions(100, 2, "profile_picks", &["t:30".into()])
        .unwrap();
    s.record_impressions(110, 0, "discovery", &["t:10".into(), "t:40".into()])
        .unwrap();
    s.record_impressions(110, 2, "profile_picks", &["t:50".into()])
        .unwrap();
    s.record_impressions(120, 0, "discovery", &["t:10".into(), "t:60".into()])
        .unwrap();
    s.record_impressions(120, 2, "profile_picks", &["t:70".into()])
        .unwrap();
    // Same-day idempotency: re-recording does not error or duplicate.
    s.record_impressions(120, 0, "discovery", &["t:10".into(), "t:60".into()])
        .unwrap();

    let got = s
        .last_impression_days(&[0, 2], &["discovery", "profile_picks"], 105, 120)
        .unwrap();
    assert_eq!(got.len(), 3);
    assert_eq!(got.get("t:10"), Some(&110));
    assert_eq!(got.get("t:40"), Some(&110));
    assert_eq!(got.get("t:50"), Some(&110));
    assert!(!got.contains_key("t:20"));
    assert!(!got.contains_key("t:30"));
    assert!(!got.contains_key("t:60"));
    assert!(!got.contains_key("t:70"));

    // Filtering by profile/bucket narrows results.
    let picks_only = s
        .last_impression_days(&[2], &["profile_picks"], 100, 121)
        .unwrap();
    assert_eq!(picks_only.len(), 3);
    assert_eq!(picks_only.get("t:30"), Some(&100));
    assert_eq!(picks_only.get("t:50"), Some(&110));
    assert_eq!(picks_only.get("t:70"), Some(&120));
}

#[test]
fn theme_history_and_profile_home_rows() {
    let mut s = Store::open_in_memory().unwrap();
    s.record_theme(100, "noir").unwrap();
    s.record_theme(105, "scifi").unwrap();
    s.record_theme(105, "thriller").unwrap();
    s.record_theme(110, "comedy").unwrap();

    let recent = s.recent_themes(102, 110).unwrap();
    assert_eq!(recent, std::collections::HashSet::from(["thriller".to_string()]));

    let p1 = ProfileId::DEFAULT;
    let p2 = s.create_profile("Guest", 2).unwrap().id;
    let p1_items = vec![ItemRef::trex(Kind::Movie, "1")];
    let p2_items = vec![
        ItemRef::jf(Kind::Show, "S1"),
        ItemRef::trex(Kind::Movie, "2"),
    ];
    s.set_profile_home_row(p1, "picks", &p1_items).unwrap();
    s.set_profile_home_row(p2, "picks", &p2_items).unwrap();
    assert_eq!(s.profile_home_row(p2, "picks").unwrap(), p2_items);

    let p2_replaced = vec![ItemRef::trex(Kind::Movie, "9")];
    s.set_profile_home_row(p2, "picks", &p2_replaced).unwrap();
    assert_eq!(s.profile_home_row(p2, "picks").unwrap(), p2_replaced);

    s.record_impressions(100, 0, "discovery", &["t:0".into()])
        .unwrap();
    s.record_impressions(100, p1.0, "profile_picks", &["t:1".into()])
        .unwrap();
    s.record_impressions(100, p2.0, "profile_picks", &["t:2".into()])
        .unwrap();

    s.delete_profile(p2).unwrap();

    assert!(s.profile_home_row(p2, "picks").unwrap().is_empty());
    assert_eq!(s.profile_home_row(p1, "picks").unwrap(), p1_items);
    assert!(s
        .last_impression_days(&[p2.0], &["profile_picks"], 0, 200)
        .unwrap()
        .is_empty());
    assert_eq!(
        s.last_impression_days(&[0], &["discovery"], 0, 200)
            .unwrap()
            .get("t:0"),
        Some(&100)
    );
    assert_eq!(
        s.last_impression_days(&[p1.0], &["profile_picks"], 0, 200)
            .unwrap()
            .get("t:1"),
        Some(&100)
    );
}

#[test]
fn purge_caches_prunes_old_impressions_and_themes() {
    let mut s = Store::open_in_memory().unwrap();
    let today = ember_data::rows::local_day(ember_data::store::now());
    s.record_impressions(today - 61, 0, "discovery", &["t:old1".into(), "t:old2".into()])
        .unwrap();
    s.record_impressions(today - 10, 0, "discovery", &["t:new".into()])
        .unwrap();
    s.record_theme(today - 61, "old_theme").unwrap();
    s.record_theme(today - 10, "new_theme").unwrap();

    let purged = s.purge_caches().unwrap();
    assert_eq!(purged.impressions, 3);

    let imps = s
        .last_impression_days(&[0], &["discovery"], today - 100, today + 1)
        .unwrap();
    assert_eq!(imps.len(), 1);
    assert_eq!(imps.get("t:new"), Some(&(today - 10)));

    let themes = s.recent_themes(today - 100, today + 1).unwrap();
    assert_eq!(
        themes,
        std::collections::HashSet::from(["new_theme".to_string()])
    );
}

#[test]
fn home_row_order_filters_watched_per_profile_and_dedupes() {
    use std::collections::HashSet;

    let mut s = Store::open_in_memory().unwrap();
    let p1 = ProfileId::DEFAULT;
    let profiles = s.profiles().unwrap();
    assert!(profiles.len() >= 2);
    let p2 = profiles[1].id;

    // Seed Jellyfin items:
    // - jf_w1 (tmdb 1001): played by default Jellyfin user (Profile 1)
    // - jf_prog (tmdb 1002): in-progress for Continue Watching
    // - jf_extra: extra unwatched Jellyfin item
    s.replace_jellyfin_library(
        &[
            JellyfinItemRow {
                id: "jf_w1".into(),
                kind: "movie".into(),
                title: "Cross Source Watched".into(),
                sort_name: "Cross Source Watched".into(),
                year: Some(2020),
                tmdb: Some("1001".into()),
                rating: Some(8.1),
                poster: "https://img/jf_w1.jpg".into(),
                backdrop: "https://img/jf_w1_bd.jpg".into(),
                played: true,
                ..Default::default()
            },
            JellyfinItemRow {
                id: "jf_prog".into(),
                kind: "movie".into(),
                title: "In Progress Movie".into(),
                sort_name: "In Progress Movie".into(),
                year: Some(2021),
                tmdb: Some("1002".into()),
                runtime_secs: 6000,
                rating: Some(7.8),
                poster: "https://img/jf_prog.jpg".into(),
                backdrop: "https://img/jf_prog_bd.jpg".into(),
                ..Default::default()
            },
        ],
        &[],
    )
    .unwrap();

    // Seed Trex catalogue:
    // - 1001: Trex copy of Cross Source Watched (same tmdb "1001")
    // - 1002: Trex movie directly marked watched on p1
    // - 1010..1059: 50 distinct Trex movies (tmdb 2010..2059)
    // - 2010..2039: 30 distinct Trex shows (tmdb 3010..3039)
    let mut cat = TrexCatalogue {
        categories: vec![
            ("movie".into(), "c_m".into(), "Drama".into(), "Drama".into()),
            ("show".into(), "c_s".into(), "Drama".into(), "Drama".into()),
        ],
        ..Default::default()
    };
    cat.movies.push(movie(
        1001,
        "Cross Source Watched",
        2020,
        Some("1001"),
        1_700_000_001,
        0,
        &["c_m"],
    ));
    cat.movies.push(movie(
        1002,
        "Trex Direct Watched",
        2021,
        Some("1003"),
        1_700_000_002,
        0,
        &["c_m"],
    ));
    for i in 10..60 {
        cat.movies.push(movie(
            1000 + i,
            &format!("Catalog Movie {i}"),
            2020,
            Some(&format!("{}", 2000 + i)),
            1_700_000_000 + i,
            0,
            &["c_m"],
        ));
    }
    for i in 10..40 {
        let mut sh = series(2000 + i, &format!("Catalog Show {i}"), 1_700_000_000 + i);
        sh.tmdb = Some(format!("{}", 3000 + i));
        sh.categories = vec!["c_s".into()];
        cat.series.push(sh);
    }
    s.replace_trex_catalogue(&cat).unwrap();
    for i in 10..20 {
        s.put_trex_details(
            "movie",
            &(1000 + i).to_string(),
            &serde_json::json!({"backdrop_path": [format!("https://img/bd_{i}.jpg")]}),
            None,
        )
        .unwrap();
    }

    // Profile 1: My List + Continue Watching + Trex direct watched (1002).
    // Profile 2: My List + Continue Watching (nothing watched).
    s.toggle_my_list(p1, &ItemRef::trex(Kind::Movie, "1059"))
        .unwrap();
    s.record_progress(p1, &ItemRef::jf(Kind::Movie, "jf_prog"), 1200, 6000)
        .unwrap();
    s.mark_watched(p1, &ItemRef::trex(Kind::Movie, "1002"), true)
        .unwrap();

    s.toggle_my_list(p2, &ItemRef::trex(Kind::Movie, "1058"))
        .unwrap();
    s.record_progress(p2, &ItemRef::jf(Kind::Movie, "jf_prog"), 600, 6000)
        .unwrap();

    // Spotlight buffer: starts with cross-source watched (1001) + 5 unwatched (1010..=1014) + 1015.
    s.set_home_row(
        "spotlight",
        &[
            ItemRef::trex(Kind::Movie, "1001"),
            ItemRef::trex(Kind::Movie, "1010"),
            ItemRef::trex(Kind::Movie, "1011"),
            ItemRef::trex(Kind::Movie, "1012"),
            ItemRef::trex(Kind::Movie, "1013"),
            ItemRef::trex(Kind::Movie, "1014"),
            ItemRef::trex(Kind::Movie, "1015"),
        ],
    )
    .unwrap();

    // Daily Picks: starts with Spotlight overlap (1010), cross-source watched (1001),
    // direct watched (1002), then 1016..=1025 (10 items -> trim8 => 8 items: 1016..=1023).
    let mut dp = vec![
        ItemRef::trex(Kind::Movie, "1010"),
        ItemRef::trex(Kind::Movie, "1001"),
        ItemRef::trex(Kind::Movie, "1002"),
    ];
    for i in 16..=25 {
        dp.push(ItemRef::trex(Kind::Movie, (1000 + i).to_string()));
    }
    s.set_home_row("daily_picks", &dp).unwrap();

    // Daily Theme: overlaps daily_picks (1016), then 1024..=1033 (10 items -> 1024..=1031).
    let mut dt = vec![ItemRef::trex(Kind::Movie, "1016")];
    for i in 24..=33 {
        dt.push(ItemRef::trex(Kind::Movie, (1000 + i).to_string()));
    }
    s.set_home_row("daily_theme", &dt).unwrap();
    s.set_meta("daily_theme_title", "90s Thrillers").unwrap();

    // Profile Picks: distinct per profile.
    // p1 gets overlap with daily_theme (1024) + 1034..=1042 (9 items -> 8 items).
    let mut p1_picks = vec![ItemRef::trex(Kind::Movie, "1024")];
    for i in 34..=42 {
        p1_picks.push(ItemRef::trex(Kind::Movie, (1000 + i).to_string()));
    }
    s.set_profile_home_row(p1, "profile_picks", &p1_picks)
        .unwrap();

    // p2 gets 2010..=2017 (8 shows).
    let p2_picks: Vec<ItemRef> = (10..=17)
        .map(|i| ItemRef::trex(Kind::Show, (2000 + i).to_string()))
        .collect();
    s.set_profile_home_row(p2, "profile_picks", &p2_picks)
        .unwrap();

    // Trending movies: starts with cross-source watched (1001), direct watched (1002),
    // then 1043..=1050 (8 items).
    let mut mt = vec![
        ItemRef::trex(Kind::Movie, "1001"),
        ItemRef::trex(Kind::Movie, "1002"),
    ];
    for i in 43..=50 {
        mt.push(ItemRef::trex(Kind::Movie, (1000 + i).to_string()));
    }
    s.set_home_row("trex_movie_trend", &mt).unwrap();

    // Trending shows: 2018..=2025 (8 shows).
    let st: Vec<ItemRef> = (18..=25)
        .map(|i| ItemRef::trex(Kind::Show, (2000 + i).to_string()))
        .collect();
    s.set_home_row("trex_show_trend", &st).unwrap();

    // New movies: 1051..=1058 (8 items).
    let mn: Vec<ItemRef> = (51..=58)
        .map(|i| ItemRef::trex(Kind::Movie, (1000 + i).to_string()))
        .collect();
    s.set_home_row("trex_movie_new", &mn).unwrap();

    // New shows: 2026..=2033 (8 shows).
    let sn: Vec<ItemRef> = (26..=33)
        .map(|i| ItemRef::trex(Kind::Show, (2000 + i).to_string()))
        .collect();
    s.set_home_row("trex_show_new", &sn).unwrap();

    let h1 = s.home(p1).unwrap();
    let row_ids: Vec<&str> = h1.rows.iter().map(|r| r.id).collect();
    assert_eq!(
        row_ids,
        vec![
            "my_list",
            "continue",
            "daily_picks",
            "daily_theme",
            "profile_picks",
            "trex_movie_trend",
            "trex_show_trend",
            "trex_movie_new",
            "trex_show_new",
        ]
    );

    // Dynamic titles.
    let theme_row = h1.rows.iter().find(|r| r.id == "daily_theme").unwrap();
    assert_eq!(theme_row.title, "90s Thrillers");
    let p1_picks_row = h1.rows.iter().find(|r| r.id == "profile_picks").unwrap();
    assert_eq!(p1_picks_row.title, "Picked for Han");

    // Spotlight for p1 hides cross-source watched 1001 and returns 5 slides (1010..=1014).
    assert_eq!(h1.spotlight.len(), 5);
    assert!(h1.spotlight.iter().all(|sp| sp.item.id != "1001"));

    // Cross-source watched (1001) and direct watched (1002) never appear in any computed row on p1 Home.
    let p1_computed_ids: Vec<String> = h1
        .rows
        .iter()
        .filter(|r| r.id != "my_list" && r.id != "continue")
        .flat_map(|r| r.items.iter().map(|c| c.item.id.clone()))
        .collect();
    assert!(!p1_computed_ids.contains(&"1001".to_string()));
    assert!(!p1_computed_ids.contains(&"1002".to_string()));

    // Cross-row deduplication: no tkey appears twice across Spotlight + computed rows on p1.
    let mut seen_tkeys = HashSet::new();
    for sp in &h1.spotlight {
        let (tk, _) = ember_data::discover::item_keys(&s, &sp.item);
        assert!(seen_tkeys.insert(tk), "duplicate spotlight tkey");
    }
    for r in h1
        .rows
        .iter()
        .filter(|r| r.id != "my_list" && r.id != "continue")
    {
        for c in &r.items {
            let (tk, _) = ember_data::discover::item_keys(&s, &c.item);
            assert!(
                seen_tkeys.insert(tk.clone()),
                "duplicate tkey {tk} in row {}",
                r.id
            );
        }
    }

    // Profile 2 sees 1001 in Spotlight and Trending, and its own "Picked for Nur" row.
    let h2 = s.home(p2).unwrap();
    assert_eq!(h2.spotlight.len(), 5);
    assert_eq!(h2.spotlight[0].item, ItemRef::trex(Kind::Movie, "1001"));
    let h2_picks = h2.rows.iter().find(|r| r.id == "profile_picks").unwrap();
    assert_eq!(h2_picks.title, "Picked for Nur");
    assert_eq!(h2_picks.items[0].item, ItemRef::trex(Kind::Show, "2010"));

    // Trex browse does NOT hide watched items for p1, and caps at 16 with watched badges.
    let browse = s.trex_browse(p1, Kind::Movie).unwrap();
    let browse_trend = browse.iter().find(|r| r.id == "trex_trending").unwrap();
    assert_eq!(browse_trend.items[0].item, ItemRef::trex(Kind::Movie, "1001"));
    let direct_card = browse_trend
        .items
        .iter()
        .find(|c| c.item == ItemRef::trex(Kind::Movie, "1002"))
        .expect("watched item stays visible in trex_browse");
    assert!(direct_card.watched);
}
