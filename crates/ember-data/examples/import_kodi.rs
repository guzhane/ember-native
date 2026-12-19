//! One-shot import of the old Kodi setup's My List into the configured `ember.db`
//! (see `ember_data::import`). Sources are only read.
//!
//!   cargo run --release -p ember-data --example import_kodi -- \
//!       [--force] [--dry-run] [--kodi-db MyVideos131.db] mylist.json [more mylist.json …]
//!
//! On the Pi the sources are `/mnt/le-ro/.kodi/userdata/addon_data/plugin.video.ember/mylist.json`,
//! `…/plugin.video.trekvod/mylist.json` and `/mnt/le-ro/.kodi/userdata/Database/MyVideos131.db`
//! (IMDb ids for library entries). Runs once (`meta.kodi_import`); `--force` runs again (entries
//! already in My List are left alone either way). Run it after a Jellyfin library sync.

use ember_data::config::Config;
use ember_data::model::ProfileId;
use ember_data::store::{now, Store};
use rusqlite::{Connection, OpenFlags};
use std::collections::HashMap;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (mut force, mut dry, mut kodi_db, mut files) = (false, false, None, Vec::new());
    while let Some(a) = args.next() {
        match a.as_str() {
            "--force" => force = true,
            "--dry-run" => dry = true,
            "--kodi-db" => kodi_db = args.next(),
            _ => files.push(a),
        }
    }
    if files.is_empty() {
        return Err("usage: import_kodi [--force] [--dry-run] [--kodi-db DB] mylist.json…".into());
    }
    let cfg = Config::load()?;
    let db = cfg.db_path();
    let mut store = Store::open(&db)?;
    if let (Some(t), false) = (store.meta("kodi_import")?, force) {
        println!("already imported (meta.kodi_import = {t}); --force to run again");
        return Ok(());
    }
    let (movies, shows) = (
        store
            .jellyfin_wall(
                ProfileId::DEFAULT,
                ember_data::model::Kind::Movie,
                Default::default(),
            )?
            .len(),
        store
            .jellyfin_wall(
                ProfileId::DEFAULT,
                ember_data::model::Kind::Show,
                Default::default(),
            )?
            .len(),
    );
    println!(
        "ember.db: {} (Jellyfin library here: {movies} movies, {shows} shows)",
        db.display()
    );
    let mut lib_imdb: HashMap<String, String> = HashMap::new();
    if let Some(p) = &kodi_db {
        let c = Connection::open_with_flags(p, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut st = c.prepare(
            "SELECT media_type, media_id, value FROM uniqueid WHERE type='imdb' AND value LIKE 'tt%'",
        )?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for r in rows {
            let (t, id, imdb) = r?;
            lib_imdb.insert(format!("{t}:{id}"), imdb);
        }
        println!("kodi library ids with an IMDb id: {}", lib_imdb.len());
    }
    // A dry run works on a throwaway copy of the database.
    let tmp;
    if dry {
        tmp = tempfile_copy(&db)?;
        store = Store::open(&tmp)?;
    }
    let (mut added, mut present, mut skipped) = (0, 0, 0);
    for f in &files {
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(f)?)?;
        let n = v.as_object().map_or(0, |o| o.len());
        let r = ember_data::import::import_my_list(&mut store, ProfileId::DEFAULT, &v, &lib_imdb)?;
        println!("{f}: {n} entries");
        for (item, title) in &r.added {
            println!("  added: {title} [{item}]");
        }
        for (item, title) in &r.present {
            println!("  already there: {title} [{item}]");
        }
        for s in &r.skipped {
            println!("  skipped: {s}");
        }
        added += r.added.len();
        present += r.present.len();
        skipped += r.skipped.len();
    }
    println!("My List: {added} added, {present} already there, {skipped} skipped");
    println!("Trex watch history: nothing to import (the old add-on never wrote history.json)");
    if !dry {
        store.set_meta("kodi_import", &now().to_string())?;
    } else {
        println!("dry run: ember.db unchanged");
    }
    Ok(())
}

fn tempfile_copy(db: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    let dir = std::env::temp_dir().join(format!("ember-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let to = dir.join("ember.db");
    if db.exists() {
        // Through SQLite so committed WAL pages come along.
        let c = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(std::io::Error::other)?;
        c.execute("VACUUM INTO ?", [to.to_string_lossy()])
            .map_err(std::io::Error::other)?;
    }
    Ok(to)
}
