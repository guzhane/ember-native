//! SPEC §1 targets on a catalogue the size of the real one (~23k movies, ~6.6k series):
//! search/filter ≤ 20 ms and Info lookup ≤ 30 ms.
//!
//! Run in release mode (the numbers are meaningless unoptimised):
//!   cargo test --release -p ember-data --test store_bench -- --ignored --nocapture
//! On the Pi: build with `--target aarch64-unknown-linux-gnu --no-run` (e.g. in the
//! tools/pi/cross-build-app.sh image), copy the test binary over and run it with
//! `--ignored --nocapture`. Also measures the worst wait of a UI write while a second
//! catalogue sync runs.

mod common;

use ember_data::model::{ItemRef, Kind, ProfileId, TrexQuery, TrexSort};
use ember_data::store::Store;
use std::time::{Duration, Instant};

/// Worst of the first (cold: fresh statement, unwarmed pages) call and `runs` repeats.
fn time<T>(runs: u32, mut f: impl FnMut() -> T) -> (Duration, T) {
    let t = Instant::now();
    let mut out = f();
    let mut worst = t.elapsed();
    for _ in 0..runs {
        let t = Instant::now();
        out = f();
        worst = worst.max(t.elapsed());
    }
    (worst, out)
}

#[test]
#[ignore = "benchmark: run with --release -- --ignored"]
fn search_filter_and_info_meet_targets() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("ember.db")).unwrap();
    let cat = common::catalogue(23_000, 6_600);
    let t = Instant::now();
    store.replace_trex_catalogue(&cat).unwrap();
    println!("load 23000 movies + 6600 series: {:?}", t.elapsed());
    // Details for the info lookups, like after a few Info visits.
    for m in cat.movies.iter().step_by(97) {
        let info = serde_json::json!({"plot": "p", "genre": "Drama", "duration_secs": 5400,
            "video": {"width": 1920}, "audio": {"codec_name": "eac3", "channels": 6}, "backdrop_path": ["https://image.tmdb.org/t/p/original/b.jpg"]});
        store
            .put_trex_details("movie", &m.stream_id.to_string(), &info, None)
            .unwrap();
    }
    // A second sync replaces the catalogue while the "UI" keeps writing on its own
    // connection: its worst wait is the write-lock stall the user could feel.
    let path = dir.path().join("ember.db");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ui = {
        let (path, stop) = (path.clone(), stop.clone());
        std::thread::spawn(move || {
            let ui = Store::open(&path).unwrap();
            let mut worst = Duration::ZERO;
            let mut n = 0u32;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let t = Instant::now();
                ui.set_meta("ui_probe", &n.to_string()).unwrap();
                worst = worst.max(t.elapsed());
                n += 1;
                std::thread::sleep(Duration::from_millis(5));
            }
            (worst, n)
        })
    };
    let t = Instant::now();
    store.replace_trex_catalogue(&cat).unwrap();
    println!("re-sync (inactive generation + flip): {:?}", t.elapsed());
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let (ui_worst, writes) = ui.join().unwrap();
    println!(
        "UI write during re-sync: worst {:.1} ms over {writes} writes",
        ui_worst.as_secs_f64() * 1e3
    );
    drop(store);
    if let Ok(keep) = std::env::var("EMBER_BENCH_KEEP_DB") {
        std::fs::copy(dir.path().join("ember.db"), keep).unwrap(); // for EXPLAIN QUERY PLAN
    }
    // Measure through a fresh connection, like the UI's. The search index is built once per
    // catalogue sync (the app does it at startup and on Change::Trex), not per keystroke.
    let store = Store::open(&dir.path().join("ember.db")).unwrap();
    let t = Instant::now();
    store.prepare_search().unwrap();
    println!("search index build (once per sync): {:?}", t.elapsed());

    let q = |kind, text: &str, cat: Option<&str>, year, sort, offset| TrexQuery {
        kind,
        text: text.into(),
        category: cat.map(str::to_string),
        year,
        sort,
        offset,
        limit: 64,
    };
    let cases = [
        (
            "movies: no filter",
            q(Kind::Movie, "", None, None, TrexSort::Added, 0),
        ),
        (
            "movies: no filter, deep offset",
            q(Kind::Movie, "", None, None, TrexSort::Added, 15_000),
        ),
        (
            "movies: by rating",
            q(Kind::Movie, "", None, None, TrexSort::Rating, 0),
        ),
        (
            "movies: text 'night'",
            q(Kind::Movie, "night", None, None, TrexSort::Added, 0),
        ),
        (
            "movies: text 'the' (common)",
            q(Kind::Movie, "the", None, None, TrexSort::Added, 0),
        ),
        (
            "movies: text 'e' (1 char)",
            q(Kind::Movie, "e", None, None, TrexSort::Added, 0),
        ),
        (
            "movies: text 'da' (2 chars)",
            q(Kind::Movie, "da", None, None, TrexSort::Added, 0),
        ),
        (
            "movies: text 'dark night'",
            q(Kind::Movie, "dark night", None, None, TrexSort::Added, 0),
        ),
        (
            "movies: category",
            q(Kind::Movie, "", Some("m7"), None, TrexSort::Added, 0),
        ),
        (
            "movies: year",
            q(Kind::Movie, "", None, Some(2001), TrexSort::Added, 0),
        ),
        (
            "movies: text+cat+year",
            q(
                Kind::Movie,
                "lo",
                Some("m3"),
                Some(1999),
                TrexSort::Added,
                0,
            ),
        ),
        (
            "movies: text+year, rating",
            q(Kind::Movie, "star", None, Some(2010), TrexSort::Rating, 0),
        ),
        (
            "series: no filter",
            q(Kind::Show, "", None, None, TrexSort::Added, 0),
        ),
        (
            "series: text 'king'",
            q(Kind::Show, "king", None, None, TrexSort::Added, 0),
        ),
        (
            "series: category+year",
            q(Kind::Show, "", Some("s4"), Some(2015), TrexSort::Added, 0),
        ),
    ];
    let mut worst_search = Duration::ZERO;
    for (name, query) in &cases {
        let (d, page) = time(20, || store.trex_search(ProfileId::DEFAULT, query).unwrap());
        println!(
            "{name:<32} {:>8.3} ms  total={:>6} page={}",
            d.as_secs_f64() * 1e3,
            page.total,
            page.items.len()
        );
        worst_search = worst_search.max(d);
    }
    let (d, _) = time(20, || {
        (
            store.trex_categories(Kind::Movie).unwrap(),
            store.trex_years(Kind::Movie).unwrap(),
        )
    });
    println!(
        "{:<32} {:>8.3} ms",
        "filter options (cats+years)",
        d.as_secs_f64() * 1e3
    );
    worst_search = worst_search.max(d);

    let mut worst_info = Duration::ZERO;
    for (name, item) in [
        (
            "info: movie with details",
            ItemRef::trex(Kind::Movie, cat.movies[0].stream_id.to_string()),
        ),
        (
            "info: movie without details",
            ItemRef::trex(Kind::Movie, cat.movies[1].stream_id.to_string()),
        ),
        (
            "info: show",
            ItemRef::trex(Kind::Show, cat.series[10].series_id.to_string()),
        ),
    ] {
        let (d, det) = time(50, || store.details(ProfileId::DEFAULT, &item).unwrap());
        assert!(det.is_some());
        println!("{name:<32} {:>8.3} ms", d.as_secs_f64() * 1e3);
        worst_info = worst_info.max(d);
    }
    let (d, _) = time(20, || {
        store.trex_browse(ProfileId::DEFAULT, Kind::Movie).unwrap()
    });
    println!(
        "{:<32} {:>8.3} ms",
        "trex browse rows",
        d.as_secs_f64() * 1e3
    );

    println!(
        "worst search/filter: {:.3} ms, worst info: {:.3} ms",
        worst_search.as_secs_f64() * 1e3,
        worst_info.as_secs_f64() * 1e3
    );
    // SPEC target 20 ms; we hold 10 ms so a loaded Pi still has margin.
    assert!(
        worst_search <= Duration::from_millis(10),
        "search/filter {worst_search:?} > 10 ms"
    );
    assert!(
        worst_info <= Duration::from_millis(30),
        "info {worst_info:?} > 30 ms"
    );
}
