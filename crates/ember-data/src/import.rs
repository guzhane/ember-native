//! One-shot import of the old Kodi setup's user data (read-only sources; see
//! `examples/import_kodi.rs`).
//!
//! What the old setup kept, found on the LibreELEC card (2026-11-29):
//! - My List: `addon_data/plugin.video.ember/mylist.json` (and the older
//!   `plugin.video.trekvod/mylist.json`), `{ "src:kind:id": {title, poster, src, kind, id,
//!   added} }`, `src` = `lib` (Kodi library, i.e. Jellyfin through the Jellyfin add-on) or
//!   `trex`.
//! - Trex watch history would be `plugin.video.ember/history.json`; it was never written (no
//!   such file anywhere). Kodi's own `MyVideos131.db` only has a few Trex test plays without a
//!   resume point or play count, and its resume bookmarks are Jellyfin items whose positions
//!   the Jellyfin server already keeps. So there is no history to import.

use crate::model::{ItemRef, Kind, ProfileId, Source};
use crate::store::{Result, Store};
use crate::text::match_key;
use rusqlite::params;
use serde_json::Value;
use std::collections::HashMap;

/// Outcome of [`import_my_list`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MyListImport {
    /// Added: `(item, title)`.
    pub added: Vec<(ItemRef, String)>,
    /// Already in My List.
    pub present: Vec<(ItemRef, String)>,
    /// Not found here, with the reason (title only).
    pub skipped: Vec<String>,
}

fn kind_of(k: &str) -> Option<Kind> {
    match k {
        "movie" => Some(Kind::Movie),
        "show" | "tvshow" | "series" => Some(Kind::Show),
        _ => None,
    }
}

/// Adds the entries of an old `mylist.json` to `profile`'s My List, keeping their `added`
/// times.
/// Library (`lib`) entries are Kodi library ids, so they are matched to the Jellyfin library by
/// IMDb id when `lib_imdb` has one (`"movie:279" → "tt0399146"`, from Kodi's `uniqueid`
/// table), else by title (only when exactly one item matches). Trex entries keep their
/// provider ids.
pub fn import_my_list(
    store: &mut Store,
    profile: ProfileId,
    mylist: &Value,
    lib_imdb: &HashMap<String, String>,
) -> Result<MyListImport> {
    let mut out = MyListImport::default();
    let Some(entries) = mylist.as_object() else {
        return Ok(out);
    };
    let mut list: Vec<&Value> = entries.values().collect();
    list.sort_by_key(|e| e.get("added").and_then(Value::as_i64).unwrap_or(0));
    for e in list {
        let s = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let (src, title, id) = (
            s("src"),
            s("title"),
            match e.get("id") {
                Some(Value::Number(n)) => n.to_string(),
                _ => s("id"),
            },
        );
        let Some(kind) = kind_of(&s("kind")) else {
            out.skipped.push(format!("{title}: unknown kind"));
            continue;
        };
        let added = e.get("added").and_then(Value::as_i64).unwrap_or(0);
        let item = match src.as_str() {
            "trex" => Some(ItemRef::trex(kind, id.clone())),
            "lib" => {
                let k = if kind == Kind::Movie { "movie" } else { "show" };
                let by_imdb: Vec<String> = match lib_imdb.get(&format!("{k}:{id}")) {
                    Some(imdb) => ids(
                        store,
                        "SELECT id FROM jellyfin_items WHERE kind=? AND imdb=?",
                        k,
                        imdb,
                    )?,
                    None => Vec::new(),
                };
                let found = if by_imdb.len() == 1 {
                    by_imdb
                } else {
                    ids(
                        store,
                        "SELECT id FROM jellyfin_items WHERE kind=? AND mkey=?",
                        k,
                        &match_key(&title),
                    )?
                };
                match found.as_slice() {
                    [one] => Some(ItemRef::new(Source::Jellyfin, kind, one.clone())),
                    [] => {
                        out.skipped
                            .push(format!("{title}: not in the Jellyfin library"));
                        None
                    }
                    _ => {
                        out.skipped
                            .push(format!("{title}: {} Jellyfin matches", found.len()));
                        None
                    }
                }
            }
            other => {
                out.skipped
                    .push(format!("{title}: unknown source {other:?}"));
                None
            }
        };
        let Some(item) = item else { continue };
        if store.add_to_my_list(profile, &item, added)? {
            out.added.push((item, title));
        } else {
            out.present.push((item, title));
        }
    }
    Ok(out)
}

fn ids(store: &Store, sql: &str, kind: &str, v: &str) -> Result<Vec<String>> {
    let mut st = store.conn.prepare(sql)?;
    let rows = st.query_map(params![kind, v], |r| r.get(0))?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::write::JellyfinItemRow;
    use serde_json::json;

    #[test]
    fn imports_the_old_list() {
        let mut s = Store::open_in_memory().unwrap();
        let row = |id: &str, title: &str, imdb: &str| JellyfinItemRow {
            id: id.into(),
            kind: "movie".into(),
            title: title.into(),
            sort_name: title.to_lowercase(),
            imdb: Some(imdb.into()),
            ..Default::default()
        };
        s.replace_jellyfin_library(
            &[
                row("d57", "A History of Violence", "tt0399146"),
                row("x1", "Twin", "tt1"),
                row("x2", "Twin", "tt2"),
            ],
            &[],
        )
        .unwrap();
        // The real file's shape (poster URL dropped here).
        let mylist = json!({
            "lib:movie:279": {"title": "A History of Violence", "poster": "", "src": "lib",
                              "kind": "movie", "id": "279", "added": 1795790251},
            "lib:movie:5": {"title": "Twin", "src": "lib", "kind": "movie", "id": "5", "added": 1},
            "lib:movie:6": {"title": "Gone", "src": "lib", "kind": "movie", "id": "6", "added": 2},
            "trex:show:42617": {"title": "Some Show", "src": "trex", "kind": "tvshow", "id": 42617, "added": 3}
        });
        let imdb: HashMap<String, String> = [("movie:279".into(), "tt0399146".into())].into();
        let r = import_my_list(&mut s, ProfileId::DEFAULT, &mylist, &imdb).unwrap();
        let added: Vec<_> = r.added.iter().map(|(i, _)| i.to_string()).collect();
        assert_eq!(added.len(), 2, "{r:?}");
        assert!(added.contains(&ItemRef::new(Source::Jellyfin, Kind::Movie, "d57").to_string()));
        assert!(added.contains(&ItemRef::trex(Kind::Show, "42617").to_string()));
        assert_eq!(r.skipped.len(), 2, "{:?}", r.skipped);
        // Kept the old time: it sorts after the newer show.
        let ml = s.my_list(ProfileId::DEFAULT).unwrap();
        assert_eq!(
            ml[0].item,
            ItemRef::new(Source::Jellyfin, Kind::Movie, "d57")
        );
        // Running it again changes nothing.
        let again = import_my_list(&mut s, ProfileId::DEFAULT, &mylist, &imdb).unwrap();
        assert!(again.added.is_empty());
        assert_eq!(again.present.len(), 2);
    }
}
