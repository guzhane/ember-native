//! Live check against the configured services: runs one full sync into the configured
//! `ember.db` and prints what each screen would show (titles and counts only, no secrets).
//!   cargo run --release -p ember-data --example sync_check            # with art download
//!   cargo run --release -p ember-data --example sync_check -- --no-art
//!   cargo run --release -p ember-data --example sync_check -- --epg-only   # guide pass only

use ember_data::config::Config;
use ember_data::model::*;
use ember_data::store::Store;
use ember_data::sync::{Change, SyncHandle, SyncOptions};
use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = Config::load()?;
    for w in &cfg.warnings {
        eprintln!("warning: {w}");
    }
    println!("config: {:?}", cfg);
    let opts = SyncOptions {
        art: !std::env::args().any(|a| a == "--no-art"),
        ..Default::default()
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let t0 = Instant::now();
    let sync = SyncHandle::start_with(cfg.clone(), opts, move |c| {
        let _ = tx.send(c);
    })?;
    std::thread::sleep(Duration::from_millis(200));
    let epg_only = std::env::args().any(|a| a == "--epg-only");
    if epg_only {
        sync.refresh_epg();
    } else if !sync.status().running {
        sync.refresh_all();
    }
    // Wait for the full sync to start and finish (or the guide pass).
    let mut seen_running = false;
    if epg_only {
        while rx.recv_timeout(Duration::from_secs(300))? != Change::Live {}
    } else {
        loop {
            match rx.recv_timeout(Duration::from_secs(1800))? {
                Change::Status => {
                    let s = sync.status();
                    seen_running |= s.running;
                    if seen_running && !s.running {
                        break;
                    }
                }
                c => println!("  changed: {c:?} ({:.1} s)", t0.elapsed().as_secs_f64()),
            }
        }
    }
    let status = sync.status();
    println!(
        "sync done in {:.1} s; problems: {:?}",
        t0.elapsed().as_secs_f64(),
        status.problems
    );
    sync.shutdown();

    let store = Store::open(&cfg.db_path())?
        .with_art_dir(cfg.art_dir())
        .with_picon_dir(ember_data::config::expand(&cfg.live.picon_dir));
    let (m, s) = store.trex_counts()?;
    println!(
        "trex: {m} movies, {s} series, {} movie categories",
        store.trex_categories(Kind::Movie)?.len()
    );
    println!(
        "jellyfin: {} movies, {} shows",
        store
            .jellyfin_wall(ProfileId::DEFAULT, Kind::Movie, WallSort::Title)?
            .len(),
        store
            .jellyfin_wall(ProfileId::DEFAULT, Kind::Show, WallSort::Title)?
            .len()
    );
    println!(
        "live: {} groups, {} favourites",
        store.live_groups()?.len(),
        store.live_favourites()?.len()
    );
    let groups = store.live_groups()?;
    let shown: Vec<String> = groups
        .iter()
        .take(20)
        .map(|g| format!("{} ({})", g.name, g.count))
        .collect();
    println!(
        "live groups: {}{}",
        shown.join(" | "),
        if groups.len() > 20 { " | …" } else { "" }
    );
    let favs: Vec<String> = store
        .live_favourites()?
        .into_iter()
        .map(|c| format!("{}{}", c.name, if c.picon.is_some() { "*" } else { "" }))
        .collect();
    println!("live favourites (* = local picon): {}", favs.join(" | "));
    // Live TV guide (now / next).
    let t_now = ember_data::store::now();
    let fav_ids: Vec<i64> = store
        .live_favourites()?
        .iter()
        .map(|c| c.stream_id)
        .collect();
    let mut all: Vec<Channel> = Vec::new();
    for g in &groups {
        all.extend(store.live_channels(&g.id)?);
    }
    let all_ids: Vec<i64> = all.iter().map(|c| c.stream_id).collect();
    let t = Instant::now();
    store.prepare_epg()?;
    let build = t.elapsed().as_secs_f64() * 1e3;
    let t = Instant::now();
    let grid = store.epg_now_next(&all_ids, t_now)?;
    let grid_ms = t.elapsed().as_secs_f64() * 1e3;
    let with_now = grid.iter().filter(|n| n.now.is_some()).count();
    let with_next = grid.iter().filter(|n| n.next.is_some()).count();
    println!(
        "guide: synced {:?} s ago, {} ids; {with_now}/{} channels with now, {with_next} with next; build {build:.2} ms, now/next for all {grid_ms:.2} ms",
        store.epg_synced()?.map(|s| t_now - s),
        store.epg_sources()?.len(),
        all_ids.len()
    );
    let names: std::collections::HashMap<i64, (String, i64)> = all
        .iter()
        .chain(store.live_favourites()?.iter())
        .map(|c| (c.stream_id, (c.name.clone(), c.num)))
        .collect();
    let t = Instant::now();
    let favs = store.epg_now_next(&fav_ids, t_now)?;
    println!(
        "favourites now/next ({:.3} ms, local time, UTC offset {:+} h):",
        t.elapsed().as_secs_f64() * 1e3,
        ember_data::sync::utc_offset(t_now) / 3600
    );
    for n in &favs {
        let (name, num) = names.get(&n.stream_id).cloned().unwrap_or_default();
        let fmt = |p: &Option<Programme>| match p {
            Some(p) => format!("{} {}", p.span(), p.title),
            None => "—".into(),
        };
        println!(
            "  {num} · {name} · now: {} | next: {}",
            fmt(&n.now),
            fmt(&n.next)
        );
    }
    if let Some(u) = ember_data::epg::valid_until(&favs) {
        println!("  (re-query at {})", ember_data::epg::local_clock(u));
    }
    if epg_only {
        return Ok(());
    }
    let t = Instant::now();
    let home = store.home(ProfileId::DEFAULT)?;
    println!(
        "home(): {:.1} ms; rows: {}",
        t.elapsed().as_secs_f64() * 1e3,
        home.rows
            .iter()
            .map(|r| format!("{} ({})", r.title, r.items.len()))
            .collect::<Vec<_>>()
            .join(" | ")
    );
    for sp in &home.spotlight {
        println!(
            "spotlight: {} [{}] {} | {} | imdb {} rt {}",
            sp.title, sp.item, sp.meta, sp.fileinfo, sp.ratings.imdb, sp.ratings.rt
        );
    }
    for row in &home.rows {
        let titles: Vec<_> = row
            .items
            .iter()
            .take(8)
            .map(|c| format!("{} {}", c.title, c.sub).trim().to_string())
            .collect();
        println!(
            "{} ({}): {}",
            row.title,
            row.items.len(),
            titles.join(" | ")
        );
    }
    for kind in [Kind::Movie, Kind::Show] {
        for row in store.trex_browse(ProfileId::DEFAULT, kind)? {
            println!("trex {:?} {}: {}", kind, row.title, row.items.len());
        }
    }
    if let Some(v) = &status.jellyfin_version {
        println!("jellyfin server version: {v}");
    }
    let t = Instant::now();
    store.prepare_search()?;
    println!(
        "search index build: {:.1} ms",
        t.elapsed().as_secs_f64() * 1e3
    );
    let cats = store.trex_categories(Kind::Movie)?;
    let mut worst = 0f64;
    for (text, cat, year) in [
        ("the", None, None),
        ("e", None, None),
        ("night", None, None),
        ("lo", cats.first(), Some(2024)),
        ("", cats.first(), None),
        ("", None, Some(2025)),
    ] {
        let mut q = TrexQuery::new(Kind::Movie);
        q.text = text.into();
        q.category = cat.map(|c| c.id.clone());
        q.year = year;
        let t = Instant::now();
        let p = store.trex_search(ProfileId::DEFAULT, &q)?;
        let ms = t.elapsed().as_secs_f64() * 1e3;
        worst = worst.max(ms);
        println!(
            "search {text:?} cat={} year={year:?}: {} results in {ms:.2} ms (first call)",
            cat.is_some(),
            p.total
        );
    }
    println!("search worst (first calls): {worst:.2} ms");
    Ok(())
}
