//! Cast, crew and clearlogos from Trakt for the Info page (and Spotlight logos).
//!
//! Trex providers only give bare name strings, and some Jellyfin titles have no people photos
//! or no logo. Trakt's public endpoints (app key only, no login) fill those in:
//! `/{movies|shows}/{id}/people?extended=images` and `/{movies|shows}/{id}?extended=images`.
//!
//! The id must be an IMDb id or a Trakt id: a bare TMDb number would be read as a Trakt id
//! and return another title, so a TMDb-only title goes through `/search/tmdb` first.
//!
//! Results live in `trakt_cache` under `people:{item}` (JSON `[Person]`, `[]` for a miss) and
//! `logo:{item}` (URL, `""` for a miss) for [`TTL`]. Misses (404, no ids, nothing on Trakt)
//! are cached for the full TTL; network errors keep any stale copy and are retried after
//! [`RETRY`], so an Info page that is due never asks again in a loop.
//!
//! Fetched only when an Info page opens ([`crate::sync::SyncHandle::fetch_details`]) and,
//! for logos, for the Spotlight items during sync.

use crate::clients::mdblist::LookupIds;
use crate::clients::trakt::Trakt;
use crate::clients::ClientError;
use crate::model::{ItemRef, Kind, Person};
use crate::store::{now, Store};
use serde_json::{json, Value};

/// How long a lookup (hit or miss) is trusted.
pub const TTL: i64 = 7 * 86400;
/// After a network error, ask again this much later.
pub const RETRY: i64 = 3600;
/// Slots on the Info page's cast row.
pub const CAST_MAX: usize = 9;
const WRITER_JOBS: &[&str] = &[
    "Screenplay",
    "Writer",
    "Story",
    "Novel",
    "Author",
    "Book",
    "Characters",
];

pub fn people_key(item: &ItemRef) -> String {
    format!("people:{item}")
}

pub fn logo_key(item: &ItemRef) -> String {
    format!("logo:{item}")
}

/// True when `key` was never looked up or its lookup is older than [`TTL`].
pub fn due(store: &Store, key: &str) -> bool {
    match store.trakt_get(key) {
        Ok(Some((fetched, _))) => now() - fetched >= TTL,
        Ok(None) => true,
        Err(_) => false, // a broken store must not make the page ask forever
    }
}

/// Cached Trakt people for `item` (empty when unknown or a miss).
pub fn cached_people(store: &Store, item: &ItemRef) -> Vec<Person> {
    store
        .trakt_get(&people_key(item))
        .ok()
        .flatten()
        .and_then(|(_, d)| serde_json::from_str::<Vec<Value>>(&d).ok())
        .unwrap_or_default()
        .iter()
        .map(|p| Person {
            name: s(p, "name"),
            role: s(p, "role"),
            image: s(p, "image"),
        })
        .filter(|p| !p.name.is_empty())
        .collect()
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn https(u: &str) -> String {
    let u = u.trim();
    if u.is_empty() || u.starts_with("http") {
        u.to_string()
    } else {
        format!("https://{u}")
    }
}

/// First `n` distinct names from a Trakt crew department, optionally only with one of `jobs`.
fn names(dept: Option<&Value>, jobs: Option<&[&str]>, n: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in dept.and_then(|d| d.as_array()).into_iter().flatten() {
        let mut pj: Vec<&str> = p
            .get("jobs")
            .and_then(|j| j.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default();
        if let Some(j) = p.get("job").and_then(|j| j.as_str()) {
            pj.push(j);
        }
        let name = p.pointer("/person/name").and_then(|x| x.as_str()).unwrap_or("");
        let ok = jobs.is_none_or(|js| pj.iter().any(|j| js.contains(j)));
        if !name.is_empty() && ok && !out.iter().any(|o| o == name) {
            out.push(name.to_string());
        }
    }
    out.truncate(n);
    out
}

/// Trakt people payload -> up to [`CAST_MAX`] cast (role = character, image = headshot) then
/// the crew: `Director` (2) and `Writer` (3) for a movie, `Created by` (3) for a show.
pub fn trim(kind: Kind, v: &Value) -> Vec<Person> {
    let mut out = Vec::new();
    for c in v.get("cast").and_then(|c| c.as_array()).into_iter().flatten() {
        let name = c.pointer("/person/name").and_then(|x| x.as_str()).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let chars: Vec<&str> = c
            .get("characters")
            .and_then(|a| a.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
            .filter(|a: &Vec<&str>| !a.is_empty())
            .unwrap_or_else(|| c.get("character").and_then(|x| x.as_str()).into_iter().collect());
        let image = c
            .pointer("/person/images/headshot")
            .and_then(|h| h.as_array())
            .and_then(|a| a.iter().find_map(|x| x.as_str().filter(|s| !s.trim().is_empty())))
            .map(https)
            .unwrap_or_default();
        out.push(Person {
            name: name.into(),
            role: chars.join(" / ").trim_matches([' ', '/']).to_string(),
            image,
        });
        if out.len() == CAST_MAX {
            break;
        }
    }
    let crew = v.get("crew");
    let dept = |d: &str| crew.and_then(|c| c.get(d));
    let mut push = |names: Vec<String>, role: &str| {
        for n in names {
            out.push(Person {
                name: n,
                role: role.into(),
                image: String::new(),
            });
        }
    };
    if kind == Kind::Show {
        push(names(dept("created by"), None, 3), "Created by");
    } else {
        // The directing department also lists assistants and second-unit directors.
        push(names(dept("directing"), Some(&["Director"]), 2), "Director");
        // Screenwriters first (Trakt lists story/source credits in any order), then the rest.
        let mut w = names(dept("writing"), Some(&["Screenplay", "Writer"]), 3);
        for n in names(dept("writing"), Some(WRITER_JOBS), 3) {
            if !w.contains(&n) {
                w.push(n);
            }
        }
        w.truncate(3);
        push(w, "Writer");
    }
    out
}

/// First clearlogo URL from a `?extended=images` title payload.
pub fn logo_url(v: &Value) -> String {
    v.pointer("/images/logo")
        .and_then(|l| l.as_array())
        .and_then(|a| a.iter().find_map(|x| x.as_str().filter(|s| !s.trim().is_empty())))
        .map(https)
        .unwrap_or_default()
}

/// The id to put in a Trakt title path: IMDb id as is, else the Trakt id found by TMDb id.
/// `Ok(None)` when neither leads anywhere.
pub async fn trakt_ref(
    tr: &Trakt,
    kind: Kind,
    ids: &LookupIds,
) -> std::result::Result<Option<String>, ClientError> {
    if let Some(i) = ids.imdb.as_deref().map(str::trim).filter(|i| i.starts_with("tt")) {
        return Ok(Some(i.to_string()));
    }
    let Some(t) = ids
        .tmdb
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()) && *t != "0")
    else {
        return Ok(None);
    };
    Ok(tr
        .by_tmdb(kind, t)
        .await?
        .and_then(|x| x.ids.trakt)
        .map(|t| t.to_string()))
}

fn is_404(e: &ClientError) -> bool {
    matches!(e, ClientError::Status { status: 404, .. })
}

/// Remember a failed lookup: keep the stale value, ask again after [`RETRY`].
fn backoff(store: &Store, key: &str, empty: &str) {
    let old = store
        .trakt_get(key)
        .ok()
        .flatten()
        .map(|(_, d)| d)
        .unwrap_or_else(|| empty.to_string());
    let _ = store.trakt_put_at(key, &old, now() - TTL + RETRY);
}

/// Looks up whichever of people / logo is asked for and due, and caches the outcome (hit,
/// miss or retry). Without a Trakt client the lookups are recorded as misses.
pub async fn ensure(store: &Store, tr: Option<&Trakt>, item: &ItemRef, people: bool, logo: bool) {
    if item.kind == Kind::Episode {
        return;
    }
    let pk = people_key(item);
    let lk = logo_key(item);
    let people = people && due(store, &pk);
    let logo = logo && due(store, &lk);
    if !people && !logo {
        return;
    }
    let miss = |k: &str, empty: &str| {
        let _ = store.trakt_put(k, empty);
    };
    let Some(tr) = tr else {
        if people {
            miss(&pk, "[]");
        }
        if logo {
            miss(&lk, "");
        }
        return;
    };
    let ids = crate::rows::lookup_ids(store, item).unwrap_or_default();
    let r = match trakt_ref(tr, item.kind, &ids).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            if people {
                miss(&pk, "[]");
            }
            if logo {
                miss(&lk, "");
            }
            return;
        }
        Err(e) => {
            if people {
                backoff(store, &pk, "[]");
            }
            if logo {
                backoff(store, &lk, "");
            }
            if !is_404(&e) {
                eprintln!("ember: trakt lookup: {e}");
            }
            return;
        }
    };
    if people {
        match tr.people(item.kind, &r).await {
            Ok(v) => {
                let list: Vec<Value> = trim(item.kind, &v)
                    .into_iter()
                    .map(|p| json!({"name": p.name, "role": p.role, "image": p.image}))
                    .collect();
                let _ = store.trakt_put(&pk, &Value::Array(list).to_string());
            }
            Err(e) if is_404(&e) => miss(&pk, "[]"),
            Err(e) => {
                eprintln!("ember: trakt people: {e}");
                backoff(store, &pk, "[]");
            }
        }
    }
    if logo {
        match tr.title_images(item.kind, &r).await {
            Ok(v) => {
                let _ = store.trakt_put(&lk, &logo_url(&v));
            }
            Err(e) if is_404(&e) => miss(&lk, ""),
            Err(e) => {
                eprintln!("ember: trakt logo: {e}");
                backoff(store, &lk, "");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Value {
        serde_json::from_str(include_str!("../tests/fixtures/trakt_people.json")).unwrap()
    }

    #[test]
    fn trims_cast_and_crew() {
        let p = trim(Kind::Movie, &fixture());
        let cast: Vec<_> = p.iter().filter(|p| p.role != "Director" && p.role != "Writer").collect();
        assert_eq!(cast.len(), CAST_MAX, "nine cast slots");
        assert_eq!(cast[0].name, "Daniel Craig");
        assert_eq!(cast[0].role, "James Bond");
        assert_eq!(
            cast[0].image,
            "https://media.trakt.tv/people/298317/medium/headshot.webp"
        );
        let dirs: Vec<_> = p.iter().filter(|p| p.role == "Director").map(|p| p.name.as_str()).collect();
        assert_eq!(dirs, ["Cary Joji Fukunaga"], "second-unit directors left out");
        let writers: Vec<_> = p.iter().filter(|p| p.role == "Writer").map(|p| p.name.as_str()).collect();
        assert_eq!(writers.len(), 3);
        assert!(writers.contains(&"Phoebe Waller-Bridge"));
    }

    #[test]
    fn show_crew_is_created_by() {
        let v = json!({"cast": [{"characters": ["A", "B"], "person": {"name": "X", "images": {"headshot": []}}}],
                       "crew": {"created by": [{"job": "Creator", "person": {"name": "Y"}}]}});
        let p = trim(Kind::Show, &v);
        assert_eq!(p[0].role, "A / B");
        assert_eq!(p[0].image, "");
        assert_eq!(p[1].name, "Y");
        assert_eq!(p[1].role, "Created by");
    }

    #[test]
    fn logo_gets_a_scheme() {
        let v = json!({"images": {"logo": ["", "media.trakt.tv/movies/1/medium/logo.webp"]}});
        assert_eq!(logo_url(&v), "https://media.trakt.tv/movies/1/medium/logo.webp");
        assert_eq!(logo_url(&json!({})), "");
    }
}
