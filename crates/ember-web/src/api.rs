//! JSON API endpoints for the LG webOS TV app.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ember_data::clients::bazarr::find_subtitles_via_bazarr_for;
use ember_data::clients::jellyfin::{JellyfinSubtitleStream, PlaybackReport};
use ember_data::clients::mdblist::LookupIds;
use ember_data::clients::opensubtitles::OpenSubtitles;
use ember_data::clients::xtream::parse_series_info;
use ember_data::model as dm;
use ember_data::model::ProfileId;
use ember_data::store::{ProfileError, Store, StoreError};
use serde::Deserialize;
use serde_json::Value;

use crate::art::serve_art;
use crate::dto::*;
use crate::sample::{self, SampleState};
use crate::state::AppState;
use crate::stream::play_audio_codecs;
use crate::system;

fn json_err(status: StatusCode, msg: &str) -> Response {
    (status, Json(serde_json::json!({ "error": msg }))).into_response()
}

// ------------------------------------------------------------------ active profile

/// The profile a request acts for, from the `profile=<id>` query parameter (a query
/// parameter, not a header, so plain GETs need no CORS preflight). Missing →
/// [`ProfileId::DEFAULT`] (older clients); unparsable or unknown → `404
/// {"error":"unknown_profile"}`, so the client reopens its picker rather than writing into
/// another profile. Reads only `profile`, so it sits next to the handlers' own `Query<…>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveProfile(pub ProfileId);

#[derive(Deserialize)]
struct ProfileParam {
    #[serde(default)]
    profile: Option<String>,
}

/// The explicit `profile` id of a request URI: `Ok(None)` when absent, `Err(())` when it is
/// not a number (or the query does not parse).
fn profile_param(uri: &axum::http::Uri) -> Result<Option<ProfileId>, ()> {
    let q = Query::<ProfileParam>::try_from_uri(uri).map_err(|_| ())?;
    match q.0.profile {
        None => Ok(None),
        Some(v) => v.trim().parse::<i64>().map(|id| Some(ProfileId(id))).map_err(|_| ()),
    }
}

impl FromRequestParts<Arc<AppState>> for ActiveProfile {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let unknown = || json_err(StatusCode::NOT_FOUND, "unknown_profile");
        let id = match profile_param(&parts.uri) {
            Ok(None) => return Ok(ActiveProfile(ProfileId::DEFAULT)),
            Ok(Some(id)) => id,
            Err(()) => return Err(unknown()),
        };
        let exists = if state.sample {
            let s = state.sample_state.lock().unwrap_or_else(|e| e.into_inner());
            s.profile(id).is_some()
        } else {
            let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
            match store.profile(id) {
                Ok(p) => p.is_some(),
                Err(e) => {
                    eprintln!("ember-web: profile lookup: {e}");
                    return Err(json_err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "store read failed",
                    ));
                }
            }
        };
        if exists {
            Ok(ActiveProfile(id))
        } else {
            Err(unknown())
        }
    }
}

/// Whether marking a Jellyfin item (un)watched is also sent to the Jellyfin server: only for
/// the owner profile ([`ProfileId::DEFAULT`]); other profiles' watch state stays local.
pub fn sync_played_remotely(profile: ProfileId, source: dm::Source) -> bool {
    source == dm::Source::Jellyfin && profile == ProfileId::DEFAULT
}

// ------------------------------------------------------------------ /api/health

pub async fn health(State(state): State<Arc<AppState>>) -> Response {
    if state.sample {
        return Json(HealthDto {
            ok: true,
            version: env!("CARGO_PKG_VERSION"),
            sample: true,
            last_sync: None,
            sources: SourcesDto {
                jellyfin: true,
                trex: true,
                live: true,
            },
        })
        .into_response();
    }
    let (last_sync, has_jf, has_trex, has_live) = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        state.refresh_indices_if_changed(&store);
        let last_sync = store.last_sync().ok().flatten();
        let has_jf = state.jellyfin.is_some()
            || !store
                .jellyfin_wall(ProfileId::DEFAULT, dm::Kind::Movie, dm::WallSort::DateAdded)
                .unwrap_or_default()
                .is_empty()
            || !store
                .jellyfin_wall(ProfileId::DEFAULT, dm::Kind::Show, dm::WallSort::DateAdded)
                .unwrap_or_default()
                .is_empty();
        let (tm, ts) = store.trex_counts().unwrap_or((0, 0));
        let has_trex = state.xtream.is_some() || tm > 0 || ts > 0;
        let has_live = state.xtream.is_some()
            || !store.live_groups().unwrap_or_default().is_empty()
            || !store.live_favourites().unwrap_or_default().is_empty();
        (last_sync, has_jf, has_trex, has_live)
    };
    Json(HealthDto {
        ok: true,
        version: env!("CARGO_PKG_VERSION"),
        sample: false,
        last_sync,
        sources: SourcesDto {
            jellyfin: has_jf,
            trex: has_trex,
            live: has_live,
        },
    })
    .into_response()
}

// ------------------------------------------------------------------ /api/home

pub async fn home(
    State(state): State<Arc<AppState>>,
    ActiveProfile(profile): ActiveProfile,
) -> Response {
    if state.sample {
        let sample_state = state.sample_state.lock().unwrap_or_else(|e| e.into_inner());
        let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
        return Json(sample::home(
            &state.sample_dir,
            sample_state.user(profile),
            &mut art,
        ))
        .into_response();
    }
    let data = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        state.refresh_indices_if_changed(&store);
        store.home(profile)
    };
    let home = match data {
        Ok(h) => h,
        Err(e) => {
            eprintln!("ember-web: home: {e}");
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "store read failed");
        }
    };
    let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
    let spotlight = home
        .spotlight
        .iter()
        .map(|s| SpotDto {
            item: ItemRefDto::from(&s.item),
            title: s.title.clone(),
            meta: s.meta.clone(),
            ratings: RatingsDto::from(&s.ratings),
            fileinfo: s.fileinfo.clone(),
            plot: s.plot.clone(),
            backdrop: art.register(&s.backdrop),
            logo: art.register(&s.logo),
            source: s.item.source.as_str().to_string(),
        })
        .collect();
    let rows = home
        .rows
        .iter()
        .filter(|r| !r.items.is_empty())
        .map(|r| {
            let ranked = r.id.ends_with("_trend");
            RowDto {
                id: r.id.to_string(),
                title: r.title.clone(),
                kind: match r.kind {
                    dm::RowKind::Landscape => "landscape",
                    dm::RowKind::Poster => "poster",
                },
                items: r
                    .items
                    .iter()
                    .enumerate()
                    .map(|(i, c)| CardDto {
                        item: ItemRefDto::from(&c.item),
                        title: c.title.clone(),
                        sub: c.sub.clone(),
                        year: c.year,
                        image: art.register(&c.image),
                        progress: c.progress,
                        watched: c.watched,
                        episode: c.episode,
                        rank: ranked.then_some(i as u32 + 1),
                    })
                    .collect(),
            }
        })
        .collect();
    Json(HomeDto { spotlight, rows }).into_response()
}

// ------------------------------------------------------------------ /api/jellyfin

#[derive(Deserialize)]
pub struct JellyfinQuery {
    #[serde(default = "default_movie")]
    pub kind: String,
    #[serde(default = "default_date_added")]
    pub sort: String,
    #[serde(default)]
    pub offset: usize,
    #[serde(default = "default_limit_usize")]
    pub limit: usize,
}

fn default_movie() -> String {
    "movie".into()
}
fn default_date_added() -> String {
    "date_added".into()
}
fn default_limit_usize() -> usize {
    64
}
fn default_limit_u32() -> u32 {
    64
}
fn default_added() -> String {
    "added".into()
}

pub async fn jellyfin(
    State(state): State<Arc<AppState>>,
    ActiveProfile(profile): ActiveProfile,
    Query(q): Query<JellyfinQuery>,
) -> Response {
    let limit = q.limit.clamp(1, 256);
    let kind = match q.kind.as_str() {
        "show" => dm::Kind::Show,
        "movie" => dm::Kind::Movie,
        _ => return json_err(StatusCode::BAD_REQUEST, "invalid kind"),
    };
    let (wall_sort, sort_str) = match q.sort.as_str() {
        "date_added" | "" => (dm::WallSort::DateAdded, "date_added"),
        "title" => (dm::WallSort::Title, "title"),
        "year" => (dm::WallSort::Year, "year"),
        _ => return json_err(StatusCode::BAD_REQUEST, "invalid sort"),
    };
    if state.sample {
        let sample_state = state.sample_state.lock().unwrap_or_else(|e| e.into_inner());
        let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
        return Json(sample::jellyfin_wall(
            &state.sample_dir,
            sample_state.user(profile),
            &mut art,
            kind.as_str(),
            sort_str,
            q.offset,
            limit,
        ))
        .into_response();
    }
    let cards = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        state.refresh_indices_if_changed(&store);
        store.jellyfin_wall(profile, kind, wall_sort)
    };
    let cards = match cards {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ember-web: jellyfin_wall: {e}");
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "store read failed");
        }
    };
    let total = cards.len();
    let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
    let items = cards
        .iter()
        .enumerate()
        .skip(q.offset)
        .take(limit)
        .map(|(i, c)| {
            let tag = if wall_sort == dm::WallSort::DateAdded && i < 8 && !c.watched {
                "new".to_string()
            } else {
                String::new()
            };
            PosterDto {
                item: ItemRefDto::from(&c.item),
                title: c.title.clone(),
                year: c.year,
                image: art.register(&c.image),
                watched: c.watched,
                tag,
                rank: None,
            }
        })
        .collect();
    Json(JellyfinWallDto {
        total,
        offset: q.offset,
        sort: sort_str.to_string(),
        items,
    })
    .into_response()
}

// ------------------------------------------------------------------ /api/trex/browse

#[derive(Deserialize)]
pub struct TrexBrowseQuery {
    #[serde(default = "default_movie")]
    pub kind: String,
}

pub async fn trex_browse(
    State(state): State<Arc<AppState>>,
    ActiveProfile(profile): ActiveProfile,
    Query(q): Query<TrexBrowseQuery>,
) -> Response {
    let kind = match q.kind.as_str() {
        "show" => dm::Kind::Show,
        "movie" => dm::Kind::Movie,
        _ => return json_err(StatusCode::BAD_REQUEST, "invalid kind"),
    };
    if state.sample {
        let sample_state = state.sample_state.lock().unwrap_or_else(|e| e.into_inner());
        let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
        return Json(sample::trex_browse(
            &state.sample_dir,
            sample_state.user(profile),
            &mut art,
            kind.as_str(),
        ))
        .into_response();
    }
    let data = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        state.refresh_indices_if_changed(&store);
        let rows = store.trex_browse(profile, kind);
        let cats = store.trex_categories(kind);
        let years = store.trex_years(kind);
        match (rows, cats, years) {
            (Ok(r), Ok(c), Ok(y)) => Ok((r, c, y)),
            (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => Err(e),
        }
    };
    let (rows, cats, years) = match data {
        Ok(d) => d,
        Err(e) => {
            eprintln!("ember-web: trex_browse: {e}");
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "store read failed");
        }
    };
    let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
    let map_row = |id: &str, ranked: bool, art: &mut crate::art::ArtRegistry| -> Vec<PosterDto> {
        rows.iter()
            .find(|r| r.id == id)
            .map(|r| {
                r.items
                    .iter()
                    .enumerate()
                    .map(|(i, c)| PosterDto {
                        item: ItemRefDto::from(&c.item),
                        title: c.title.clone(),
                        year: c.year,
                        image: art.register(&c.image),
                        watched: c.watched,
                        tag: String::new(),
                        rank: ranked.then_some(i as u32 + 1),
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let new = map_row("trex_new", false, &mut art);
    let trending = map_row("trex_trending", true, &mut art);
    let categories = cats
        .into_iter()
        .map(|c| CategoryDto {
            id: c.id,
            name: c.name,
        })
        .collect();
    Json(TrexBrowseDto {
        new,
        trending,
        categories,
        years,
    })
    .into_response()
}

// ------------------------------------------------------------------ /api/trex/search

#[derive(Deserialize)]
pub struct TrexSearchQuery {
    #[serde(default = "default_movie")]
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub year: Option<String>,
    #[serde(default = "default_added")]
    pub sort: String,
    #[serde(default)]
    pub offset: u32,
    #[serde(default = "default_limit_u32")]
    pub limit: u32,
}

pub async fn trex_search(
    State(state): State<Arc<AppState>>,
    ActiveProfile(profile): ActiveProfile,
    Query(q): Query<TrexSearchQuery>,
) -> Response {
    let kind = match q.kind.as_str() {
        "show" => dm::Kind::Show,
        "movie" => dm::Kind::Movie,
        _ => return json_err(StatusCode::BAD_REQUEST, "invalid kind"),
    };
    let sort = match q.sort.as_str() {
        "rating" => dm::TrexSort::Rating,
        "added" | "" => dm::TrexSort::Added,
        _ => return json_err(StatusCode::BAD_REQUEST, "invalid sort"),
    };
    let year: Option<i32> = match q.year.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(y) => match y.parse::<i32>() {
            Ok(v) => Some(v),
            Err(_) => return json_err(StatusCode::BAD_REQUEST, "invalid year"),
        },
    };
    let category = q
        .category
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string);
    let limit = q.limit.clamp(1, 256);

    let mut dq = dm::TrexQuery::new(kind);
    dq.text = q.text;
    dq.category = category;
    dq.year = year;
    dq.sort = sort;
    dq.offset = q.offset;
    dq.limit = limit;

    if state.sample {
        let sample_state = state.sample_state.lock().unwrap_or_else(|e| e.into_inner());
        let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
        return Json(sample::trex_search(
            &state.sample_dir,
            sample_state.user(profile),
            &mut art,
            &dq,
        ))
        .into_response();
    }

    let page = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        state.refresh_indices_if_changed(&store);
        store.trex_search(profile, &dq)
    };
    let page = match page {
        Ok(p) => p,
        Err(e) => {
            eprintln!("ember-web: trex_search: {e}");
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "store read failed");
        }
    };
    let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
    let items = page
        .items
        .iter()
        .map(|c| PosterDto {
            item: ItemRefDto::from(&c.item),
            title: c.title.clone(),
            year: c.year,
            image: art.register(&c.image),
            watched: c.watched,
            tag: String::new(),
            rank: None,
        })
        .collect();
    Json(TrexSearchDto {
        total: page.total,
        offset: page.offset,
        items,
    })
    .into_response()
}

// ------------------------------------------------------------------ /api/info/{source}/{kind}/{id}

/// Fetches stale Trex details (`get_vod_info` / `get_series_info`) and/or MDBList ratings
/// without holding the SQLite lock across `.await`, then writes results into `Store`.
/// Never touches Trakt (`ember.service` owns Trakt refresh tokens).
async fn fetch_stale_details(state: Arc<AppState>, item: dm::ItemRef) {
    // 1. Trex provider details (when configured and missing/stale).
    if item.source == dm::Source::Trex {
        if let Some(xtream) = state.xtream.clone() {
            let kind_str = if item.kind == dm::Kind::Show {
                "show"
            } else {
                "movie"
            };
            let needs_trex = {
                let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                match store.trex_details(kind_str, &item.id).ok().flatten() {
                    Some((fetched, _)) => {
                        ember_data::store::now() - fetched >= ember_data::store::DETAILS_TTL
                    }
                    None => true,
                }
            };
            if needs_trex {
                xtream.reset_failures();
                match item.kind {
                    dm::Kind::Movie => match xtream.vod_info(&item.id).await {
                        Ok(d) => {
                            let info = match d.get("info") {
                                Some(Value::Object(m)) => Value::Object(m.clone()),
                                Some(Value::Array(_)) => Value::Object(Default::default()),
                                _ => Value::Null,
                            };
                            if info.is_object() {
                                let mut store =
                                    state.store.lock().unwrap_or_else(|e| e.into_inner());
                                let _ = store.put_trex_details("movie", &item.id, &info, None);
                            }
                        }
                        Err(e) => {
                            eprintln!(
                                "ember-web: trex vod_info failed: {}",
                                state.scrub(&e.to_string())
                            );
                        }
                    },
                    dm::Kind::Show => match xtream.series_info(&item.id).await {
                        Ok(d) => {
                            let (info, eps) = parse_series_info(&d);
                            let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = store.put_trex_details("show", &item.id, &info, Some(&eps));
                        }
                        Err(e) => {
                            eprintln!(
                                "ember-web: trex series_info failed: {}",
                                state.scrub(&e.to_string())
                            );
                        }
                    },
                    dm::Kind::Episode => {}
                }
            }
        }
    }

    // 2. MDBList ratings (when configured, not blocked, under daily cap, and ids available).
    if let Some(mdb) = state.mdblist.clone() {
        let ids: Option<(dm::Kind, LookupIds)> = {
            let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
            store
                .details(ProfileId::DEFAULT, &item)
                .ok()
                .flatten()
                .map(|d| {
                    (
                        d.item.kind,
                        LookupIds {
                            imdb: d.imdb,
                            tmdb: d.tmdb,
                            tvdb: None,
                        },
                    )
                })
        };
        if let Some((kind, ids)) = ids {
            if kind != dm::Kind::Episode {
                let k = if kind == dm::Kind::Movie {
                    "movie"
                } else {
                    "show"
                };
                let mut cands: Vec<(&str, String)> = Vec::new();
                if let Some(i) = ids.imdb.as_deref().filter(|i| i.starts_with("tt")) {
                    cands.push(("imdb", i.to_string()));
                }
                if let Some(t) = ids.tmdb.as_deref().filter(|t| !t.is_empty() && *t != "0") {
                    cands.push(("tmdb", t.to_string()));
                }
                let day = {
                    let (y, m, d) =
                        ember_data::text::civil_from_days(ember_data::store::now() / 86400);
                    format!("{y:04}-{m:02}-{d:02}")
                };
                for (src, val) in cands {
                    let key = format!("{k}:{src}:{val}");
                    let (skip, blocked) = {
                        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                        let blocked = ember_data::clients::mdblist::Mdblist::blocked_until(&store)
                            .is_some()
                            || store.mdblist_used(&day).unwrap_or(0)
                                >= ember_data::clients::mdblist::DAILY_CAP;
                        let fresh = store.mdblist_get(&key).ok().flatten().is_some_and(
                            |(fetched, _, _)| {
                                ember_data::store::now() - fetched < ember_data::store::DETAILS_TTL
                            },
                        );
                        (fresh, blocked)
                    };
                    if skip || blocked {
                        if skip {
                            break;
                        }
                        continue;
                    }
                    {
                        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                        let _ = store.mdblist_use(&day);
                    }
                    match mdb.fetch(kind, src, &val).await {
                        Ok(Some(v)) => {
                            let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = store.mdblist_put(&key, 200, Some(&v.to_string()));
                            break;
                        }
                        Ok(None) => {
                            let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                            let _ = store.mdblist_put(&key, 404, None);
                        }
                        Err(e) => {
                            eprintln!(
                                "ember-web: mdblist fetch failed: {}",
                                state.scrub(&e.to_string())
                            );
                            break;
                        }
                    }
                }
            }
        }
    }

    let mut inflight = state
        .in_flight_details
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    inflight.remove(&item);
}

fn map_episode(e: &dm::Episode, art: &mut crate::art::ArtRegistry) -> EpisodeDto {
    EpisodeDto {
        item: ItemRefDto::from(&e.item),
        season: e.season,
        episode: e.episode,
        title: e.title.clone(),
        plot: e.plot.clone(),
        thumb: art.register(&e.thumb),
        duration_secs: e.duration_secs,
        watched: e.watched,
        resume_secs: e.resume_secs,
        progress: e.progress,
        fileinfo: e.fileinfo.clone(),
    }
}

pub async fn info(
    State(state): State<Arc<AppState>>,
    ActiveProfile(profile): ActiveProfile,
    Path((source_str, kind_str, id)): Path<(String, String, String)>,
) -> Response {
    if state.sample {
        let sample_state = state.sample_state.lock().unwrap_or_else(|e| e.into_inner());
        let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
        return match sample::details(
            &state.sample_dir,
            sample_state.user(profile),
            &mut art,
            &source_str,
            &kind_str,
            &id,
        ) {
            Some(d) => Json(d).into_response(),
            None => json_err(StatusCode::NOT_FOUND, "item not found"),
        };
    }

    let (Some(source), Some(kind)) = (dm::Source::parse(&source_str), dm::Kind::parse(&kind_str))
    else {
        return json_err(StatusCode::BAD_REQUEST, "invalid source or kind");
    };
    let item_ref = dm::ItemRef::new(source, kind, id);

    let (details, completely_missing) = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        state.refresh_indices_if_changed(&store);
        let d = match store.details(profile, &item_ref) {
            Ok(Some(d)) => d,
            Ok(None) => return json_err(StatusCode::NOT_FOUND, "item not found"),
            Err(e) => {
                eprintln!("ember-web: details: {e}");
                return json_err(StatusCode::INTERNAL_SERVER_ERROR, "store read failed");
            }
        };
        let missing = match (item_ref.source, item_ref.kind) {
            (dm::Source::Trex, dm::Kind::Movie) => {
                store.trex_details("movie", &item_ref.id).ok().flatten().is_none()
            }
            (dm::Source::Trex, dm::Kind::Show) => {
                store.trex_details("show", &item_ref.id).ok().flatten().is_none()
                    || d.seasons.is_empty()
            }
            _ => false,
        };
        (d, missing)
    };

    let can_fetch = (item_ref.source == dm::Source::Trex && state.xtream.is_some())
        || state.mdblist.is_some();

    let details = if details.stale && can_fetch {
        let should_spawn = {
            let mut inflight = state
                .in_flight_details
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            inflight.insert(item_ref.clone())
        };
        if should_spawn {
            let (tx, rx) = tokio::sync::oneshot::channel::<()>();
            let st = state.clone();
            let it = item_ref.clone();
            tokio::spawn(async move {
                fetch_stale_details(st, it).await;
                let _ = tx.send(());
            });
            if completely_missing {
                let _ = tokio::time::timeout(Duration::from_millis(1500), rx).await;
                let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
                store
                    .details(profile, &item_ref)
                    .ok()
                    .flatten()
                    .unwrap_or(details)
            } else {
                details
            }
        } else {
            details
        }
    } else {
        details
    };

    let first_season_eps = if let Some(&s1) = details.seasons.first() {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store
            .episodes(profile, &details.item, s1)
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
    let dto = DetailsDto {
        item: ItemRefDto::from(&details.item),
        title: details.title,
        year: details.year,
        runtime_mins: details.runtime_mins,
        genres: details.genres,
        meta: details.meta,
        ratings: RatingsDto::from(&details.ratings),
        fileinfo: details.fileinfo,
        plot: details.plot,
        poster: art.register(&details.poster),
        backdrop: art.register(&details.backdrop),
        logo: art.register(&details.logo),
        watched: details.watched,
        resume_secs: details.resume_secs,
        progress: details.progress,
        in_my_list: details.in_my_list,
        play_label: details.play_label,
        play: details.play.as_ref().map(ItemRefDto::from),
        seasons: details.seasons,
        episodes: first_season_eps
            .iter()
            .map(|e| map_episode(e, &mut art))
            .collect(),
        cast: details
            .cast
            .iter()
            .map(|p| CastDto {
                name: p.name.clone(),
                role: p.role.clone(),
                image: art.register(&p.image),
            })
            .collect(),
        stale: details.stale,
    };
    Json(dto).into_response()
}

// ------------------------------------------------------------------ /api/episodes/{source}/{id}/{season}

pub async fn episodes(
    State(state): State<Arc<AppState>>,
    ActiveProfile(profile): ActiveProfile,
    Path((source_str, id, season)): Path<(String, String, i32)>,
) -> Response {
    if state.sample {
        let sample_state = state.sample_state.lock().unwrap_or_else(|e| e.into_inner());
        let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
        return Json(sample::episodes(
            &state.sample_dir,
            sample_state.user(profile),
            &mut art,
            &source_str,
            &id,
            season,
        ))
        .into_response();
    }
    let Some(source) = dm::Source::parse(&source_str) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid source");
    };
    let show = dm::ItemRef::new(source, dm::Kind::Show, id);
    let eps = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        state.refresh_indices_if_changed(&store);
        store.episodes(profile, &show, season)
    };
    let eps = match eps {
        Ok(e) => e,
        Err(e) => {
            eprintln!("ember-web: episodes: {e}");
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "store read failed");
        }
    };
    let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
    Json(EpisodesDto {
        season,
        episodes: eps.iter().map(|e| map_episode(e, &mut art)).collect(),
    })
    .into_response()
}

// ------------------------------------------------------------------ /api/live & /api/live/group/{id}

fn map_channels(
    store: &ember_data::store::Store,
    list: &[dm::Channel],
    art: &mut crate::art::ArtRegistry,
) -> Vec<ChannelDto> {
    let now_ts = ember_data::store::now();
    let ids: Vec<i64> = list.iter().map(|c| c.stream_id).collect();
    let guide = store.epg_now_next(&ids, now_ts).unwrap_or_default();
    list.iter()
        .enumerate()
        .map(|(i, c)| {
            let raw_icon = c.picon.as_deref().unwrap_or(c.icon.as_str());
            let nn = guide.get(i);
            ChannelDto {
                stream_id: c.stream_id,
                name: c.name.clone(),
                num: c.num,
                icon: art.register(raw_icon),
                group_id: c.group_id.clone(),
                now: nn
                    .and_then(|n| n.now.as_ref())
                    .map(|p| ProgrammeDto::from_model(p, now_ts)),
                next: nn
                    .and_then(|n| n.next.as_ref())
                    .map(|p| ProgrammeDto::from_model(p, now_ts)),
            }
        })
        .collect()
}

pub async fn live(State(state): State<Arc<AppState>>) -> Response {
    if state.sample {
        return Json(sample::live()).into_response();
    }
    let res = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        state.refresh_indices_if_changed(&store);
        let favs = store.live_favourites();
        let groups = store.live_groups();
        let epg_synced = store.epg_synced().ok().flatten();
        match (favs, groups) {
            (Ok(f), Ok(g)) => {
                let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
                let favourites = map_channels(&store, &f, &mut art);
                let groups = g
                    .into_iter()
                    .map(|grp| LiveGroupDto {
                        id: grp.id,
                        name: grp.name,
                        count: grp.count,
                        logos: grp.logos.iter().map(|l| art.register(l)).collect(),
                    })
                    .collect();
                Ok(LiveDto {
                    favourites,
                    groups,
                    epg_synced,
                })
            }
            (Err(e), _) | (_, Err(e)) => Err(e),
        }
    };
    match res {
        Ok(dto) => Json(dto).into_response(),
        Err(e) => {
            eprintln!("ember-web: live: {e}");
            json_err(StatusCode::INTERNAL_SERVER_ERROR, "store read failed")
        }
    }
}

pub async fn live_group(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    if state.sample {
        return match sample::live_group(&id) {
            Some(g) => Json(g).into_response(),
            None => json_err(StatusCode::NOT_FOUND, "group not found"),
        };
    }
    let res = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        state.refresh_indices_if_changed(&store);
        let groups = store.live_groups();
        let chs = store.live_channels(&id);
        match (groups, chs) {
            (Ok(groups), Ok(chs)) => {
                let found = groups.into_iter().find(|g| g.id == id);
                if found.is_none() && chs.is_empty() {
                    Ok(None)
                } else {
                    let name = found.map(|g| g.name).unwrap_or_else(|| id.clone());
                    let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
                    let channels = map_channels(&store, &chs, &mut art);
                    Ok(Some(LiveGroupDetailDto { id, name, channels }))
                }
            }
            (Err(e), _) | (_, Err(e)) => Err(e),
        }
    };
    match res {
        Ok(Some(dto)) => Json(dto).into_response(),
        Ok(None) => json_err(StatusCode::NOT_FOUND, "group not found"),
        Err(e) => {
            eprintln!("ember-web: live_group: {e}");
            json_err(StatusCode::INTERNAL_SERVER_ERROR, "store read failed")
        }
    }
}

// ------------------------------------------------------------------ /api/play/{source}/{kind}/{id}

async fn fetch_jf_subtitles(state: &AppState, item_id: &str) -> Vec<SubtitleDto> {
    let Some(jf) = &state.jellyfin else {
        return Vec::new();
    };
    let url = format!("{}/Items/{item_id}/PlaybackInfo", jf.base());
    let req = state
        .api_http
        .get(&url)
        .header("Authorization", jf.auth_header())
        .timeout(Duration::from_millis(1200));
    let Ok(Ok(resp)) = tokio::time::timeout(Duration::from_millis(1200), req.send()).await else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(v) = resp.json::<Value>().await else {
        return Vec::new();
    };
    let streams = v
        .get("MediaSources")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|s| s.get("MediaStreams"))
        .and_then(Value::as_array);
    let Some(streams) = streams else {
        return Vec::new();
    };
    streams
        .iter()
        .filter(|s| {
            s.get("Type").and_then(Value::as_str) == Some("Subtitle")
                && s.get("IsTextSubtitleStream")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
        })
        .filter_map(|s| {
            let index = s.get("Index").and_then(Value::as_i64)?;
            let lang = s
                .get("Language")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let title = s
                .get("DisplayTitle")
                .or_else(|| s.get("Title"))
                .and_then(Value::as_str)
                .unwrap_or(if lang.is_empty() { "Subtitle" } else { &lang })
                .to_string();
            Some(SubtitleDto {
                index,
                lang,
                title,
                url: format!("/stream/jf/{item_id}/sub/{index}"),
            })
        })
        .collect()
}

pub async fn play(
    State(state): State<Arc<AppState>>,
    ActiveProfile(profile): ActiveProfile,
    Path((source_str, kind_str, id)): Path<(String, String, String)>,
    uri: Uri,
) -> Response {
    let play_session_id = state.next_play_session_id();
    if state.sample {
        let sample_state = state.sample_state.lock().unwrap_or_else(|e| e.into_inner());
        let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
        return match sample::play(
            &state.sample_dir,
            &sample_state,
            profile,
            &mut art,
            (&source_str, &kind_str, &id),
            play_session_id,
        ) {
            Some(dto) => Json(dto).into_response(),
            None => json_err(StatusCode::NOT_FOUND, "item not found"),
        };
    }

    if source_str == "live" {
        let Ok(sid) = id.parse::<i64>() else {
            return json_err(StatusCode::BAD_REQUEST, "invalid stream id");
        };
        let title = {
            let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
            state.refresh_indices_if_changed(&store);
            let mut found = store
                .live_favourites()
                .ok()
                .and_then(|chs| chs.into_iter().find(|c| c.stream_id == sid).map(|c| c.name));
            if found.is_none() {
                if let Ok(groups) = store.live_groups() {
                    'outer: for g in groups {
                        if let Ok(chs) = store.live_channels(&g.id) {
                            if let Some(c) = chs.into_iter().find(|c| c.stream_id == sid) {
                                found = Some(c.name);
                                break 'outer;
                            }
                        }
                    }
                }
            }
            found.unwrap_or_else(|| format!("Channel {sid}"))
        };
        return Json(PlayDto {
            url: format!("/stream/live/{sid}.m3u8"),
            fallback_url: Some(format!("/stream/live/{sid}.ts")),
            live: true,
            title,
            fileinfo: String::new(),
            resume_secs: 0,
            duration_secs: 0,
            play_session_id,
            item: ItemRefDto {
                source: "live".into(),
                kind: "channel".into(),
                id: sid.to_string(),
            },
            subtitles: Vec::new(),
            can_find_subtitles: false,
            default_subtitle_lang: None,
            autoplay: false,
            next: None,
        })
        .into_response();
    }

    let (Some(source), Some(kind)) = (dm::Source::parse(&source_str), dm::Kind::parse(&kind_str))
    else {
        return json_err(StatusCode::BAD_REQUEST, "invalid source or kind");
    };
    let req_ref = dm::ItemRef::new(source, kind, id);

    let resolved = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        state.refresh_indices_if_changed(&store);
        match store.play_target(profile, &req_ref) {
            Ok(Some(t)) => {
                let fileinfo = store
                    .details(profile, &t.item)
                    .ok()
                    .flatten()
                    .map(|d| d.fileinfo)
                    .unwrap_or_default();
                let active_prof = store.profile(profile).ok().flatten();
                let default_subtitle_lang = active_prof
                    .as_ref()
                    .map(|p| p.subtitle_lang)
                    .unwrap_or_default()
                    .as_str()
                    .to_string();
                let (autoplay, next) = if t.item.kind == dm::Kind::Episode {
                    let on = active_prof.is_some_and(|p| p.autoplay);
                    let next = store.next_episode(&t.item).unwrap_or_else(|e| {
                        eprintln!("ember-web: next_episode: {e}");
                        None
                    });
                    (on, next)
                } else {
                    (false, None)
                };
                Ok(Some((t, fileinfo, default_subtitle_lang, autoplay, next)))
            }
            Ok(None) => Ok(None),
            Err(e) => Err(e),
        }
    };
    let (target, fileinfo, default_subtitle_lang, autoplay, next) = match resolved {
        Ok(Some(v)) => v,
        Ok(None) => return json_err(StatusCode::NOT_FOUND, "item not playable"),
        Err(e) => {
            eprintln!("ember-web: play_target: {e}");
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "store read failed");
        }
    };

    let (url, fallback_url, subtitles) = match target.item.source {
        dm::Source::Jellyfin => {
            let subs = fetch_jf_subtitles(&state, &target.item.id).await;
            let hls = match play_audio_codecs(&uri) {
                Some(codecs) => format!(
                    "/stream/jf/{}/hls?audio={}",
                    target.item.id,
                    codecs.join(",")
                ),
                None => format!("/stream/jf/{}/hls", target.item.id),
            };
            (format!("/stream/jf/{}", target.item.id), Some(hls), subs)
        }
        dm::Source::Trex => (
            format!(
                "/stream/trex/{}/{}",
                target.item.kind.as_str(),
                target.item.id
            ),
            Some(format!(
                "/stream/trex/{}/{}/aac",
                target.item.kind.as_str(),
                target.item.id
            )),
            Vec::new(),
        ),
    };

    let can_find_subtitles = matches!(target.item.kind, dm::Kind::Movie | dm::Kind::Episode);
    let next = next.map(|n| {
        let mut art = state.art.lock().unwrap_or_else(|e| e.into_inner());
        NextDto {
            item: ItemRefDto::from(&n.item),
            title: n.title,
            label: episode_label(n.season, n.episode),
            show_title: n.show_title,
            thumb: n
                .thumb
                .map(|t| art.register(&t))
                .filter(|t| !t.is_empty()),
        }
    });

    Json(PlayDto {
        url,
        fallback_url,
        live: false,
        title: target.title,
        fileinfo,
        resume_secs: target.resume_secs,
        duration_secs: target.duration_secs,
        play_session_id,
        item: ItemRefDto::from(&target.item),
        subtitles,
        can_find_subtitles,
        default_subtitle_lang: Some(default_subtitle_lang),
        autoplay,
        next,
    })
    .into_response()
}

// ------------------------------------------------------------------ /api/subtitles/find/{source}/{kind}/{id}

pub async fn find_subtitles(
    State(state): State<Arc<AppState>>,
    ActiveProfile(profile): ActiveProfile,
    Path((kind_str, id)): Path<(String, String)>,
) -> Response {
    find_subtitles_inner(state, profile, "jf", &kind_str, &id).await
}

pub async fn find_subtitles_with_source(
    State(state): State<Arc<AppState>>,
    ActiveProfile(profile): ActiveProfile,
    Path((source_str, kind_str, id)): Path<(String, String, String)>,
) -> Response {
    find_subtitles_inner(state, profile, &source_str, &kind_str, &id).await
}

fn subtitle_search_languages(preferred: dm::SubtitleLang, configured: &[String]) -> Vec<String> {
    let mut out = vec![preferred.as_str().to_string()];
    for l in configured {
        let code = l.trim().to_ascii_lowercase();
        if !code.is_empty() && !out.contains(&code) {
            out.push(code);
        }
    }
    out
}

async fn find_subtitles_inner(
    state: Arc<AppState>,
    profile: ProfileId,
    source_str: &str,
    kind_str: &str,
    id: &str,
) -> Response {
    let source = match source_str {
        "jf" => dm::Source::Jellyfin,
        "trex" => dm::Source::Trex,
        _ => return json_err(StatusCode::BAD_REQUEST, "invalid source"),
    };
    let kind = match kind_str {
        "movie" => dm::Kind::Movie,
        "episode" => dm::Kind::Episode,
        _ => return json_err(StatusCode::BAD_REQUEST, "invalid kind"),
    };

    if state.sample {
        return Json(FindSubtitlesResp {
            status: "unavailable".into(),
            message: "Subtitle search is unavailable in sample mode".into(),
            added: Vec::new(),
            subtitles: Vec::new(),
        })
        .into_response();
    }

    let item_ref = dm::ItemRef::new(source, kind, id);
    let (bazarr_target, subtitle_lookup, preferred_lang) = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        let bt = if source == dm::Source::Jellyfin {
            match store.bazarr_target(&item_ref) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("ember-web: bazarr_target: {e}");
                    return json_err(StatusCode::INTERNAL_SERVER_ERROR, "store read failed");
                }
            }
        } else {
            None
        };
        let sl = match store.subtitle_lookup(&item_ref) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("ember-web: subtitle_lookup: {e}");
                return json_err(StatusCode::INTERNAL_SERVER_ERROR, "store read failed");
            }
        };
        let pref = store
            .profile(profile)
            .ok()
            .flatten()
            .map(|p| p.subtitle_lang)
            .unwrap_or_default();
        (bt, sl, pref)
    };
    if bazarr_target.is_none() && subtitle_lookup.is_none() {
        return json_err(StatusCode::NOT_FOUND, "item not found");
    }

    // Step A: Jellyfin + Bazarr.
    let mut bazarr_err: Option<String> = None;
    if source == dm::Source::Jellyfin {
        if let (Some(bazarr), Some(jf), Some(bt)) = (
            state.bazarr.as_ref(),
            state.jellyfin.as_ref(),
            bazarr_target.as_ref(),
        ) {
            let map_sub = |s: JellyfinSubtitleStream| SubtitleDto {
                index: s.index,
                lang: s.lang,
                title: s.title,
                url: format!("/stream/jf/{id}/sub/{}", s.index),
            };
            match tokio::time::timeout(
                Duration::from_secs(30),
                find_subtitles_via_bazarr_for(bazarr, jf, id, bt, Some(preferred_lang.as_str())),
            )
            .await
            {
                Ok(Ok(outcome)) => {
                    if !outcome.added.is_empty() {
                        let added: Vec<SubtitleDto> =
                            outcome.added.into_iter().map(&map_sub).collect();
                        let subtitles: Vec<SubtitleDto> =
                            outcome.all.into_iter().map(&map_sub).collect();
                        let message = if added.len() == 1 {
                            format!("Added {} subtitle", added[0].title)
                        } else {
                            format!("Added {} subtitles", added.len())
                        };
                        return Json(FindSubtitlesResp {
                            status: "found".into(),
                            message,
                            added,
                            subtitles,
                        })
                        .into_response();
                    }
                }
                Ok(Err(e)) => {
                    bazarr_err = Some(state.cfg.scrub(&e.to_string()));
                }
                Err(_) => {
                    bazarr_err = Some("Subtitle search timed out".into());
                }
            }
        }
    }

    // Step B: Trex, or Jellyfin fallback via OpenSubtitles.
    let mut resolved_imdb = false;
    if let Some(lookup) = subtitle_lookup {
        let imdb_id = match lookup.imdb {
            Some(id) => Some(id),
            None => match (state.mdblist.as_ref(), lookup.tmdb.as_deref()) {
                (Some(mdb), Some(tmdb)) => {
                    mdb.resolve_imdb(lookup.kind, tmdb).await.ok().flatten()
                }
                _ => None,
            },
        };
        if let Some(imdb_id) = imdb_id {
            resolved_imdb = true;
            let os = state
                .opensubtitles_base
                .as_deref()
                .map(|b| OpenSubtitles::with_base(state.api_http.clone(), b))
                .unwrap_or_else(|| OpenSubtitles::new(state.api_http.clone()));
            let langs = subtitle_search_languages(preferred_lang, &state.cfg.bazarr.languages);
            let search_fut = async {
                match lookup.kind {
                    dm::Kind::Movie => os.search_movie(&imdb_id, &langs).await,
                    dm::Kind::Episode => {
                        let season = lookup.season.unwrap_or(1);
                        let episode = lookup.episode.unwrap_or(1);
                        os.search_episode(&imdb_id, season, episode, &langs).await
                    }
                    dm::Kind::Show => Ok(Vec::new()),
                }
            };
            if let Ok(Ok(found)) = tokio::time::timeout(Duration::from_secs(15), search_fut).await
            {
                if !found.is_empty() {
                    let added: Vec<SubtitleDto> = {
                        let mut reg = state
                            .external_subs
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        found
                            .into_iter()
                            .enumerate()
                            .map(|(i, sub)| {
                                let token = reg.register(sub.url);
                                SubtitleDto {
                                    index: -(i as i64 + 1),
                                    lang: sub.lang,
                                    title: sub.title,
                                    url: format!("/stream/sub/{token}"),
                                }
                            })
                            .collect()
                    };
                    let message = if added.len() == 1 {
                        format!("Added {} subtitle", added[0].title)
                    } else {
                        format!("Added {} subtitles", added.len())
                    };
                    let mut subtitles = if source == dm::Source::Jellyfin {
                        fetch_jf_subtitles(&state, id).await
                    } else {
                        Vec::new()
                    };
                    subtitles.extend(added.iter().cloned());
                    return Json(FindSubtitlesResp {
                        status: "found".into(),
                        message,
                        added,
                        subtitles,
                    })
                    .into_response();
                }
            }
        }
    }

    if source == dm::Source::Jellyfin
        && (state.bazarr.is_none() || state.jellyfin.is_none())
        && !resolved_imdb
    {
        return Json(FindSubtitlesResp {
            status: "unavailable".into(),
            message: "Bazarr is not configured".into(),
            added: Vec::new(),
            subtitles: Vec::new(),
        })
        .into_response();
    }

    if let Some(message) = bazarr_err {
        return Json(FindSubtitlesResp {
            status: "error".into(),
            message,
            added: Vec::new(),
            subtitles: Vec::new(),
        })
        .into_response();
    }

    let message = if resolved_imdb {
        "No subtitles found"
    } else {
        "No IMDb ID found for subtitles"
    };
    Json(FindSubtitlesResp {
        status: "not_found".into(),
        message: message.into(),
        added: Vec::new(),
        subtitles: Vec::new(),
    })
    .into_response()
}

// ------------------------------------------------------------------ /api/subtitles/sync/{source}/{kind}/{id}

pub async fn sync_subtitle(
    State(state): State<Arc<AppState>>,
    Path((source_str, kind_str, id)): Path<(String, String, String)>,
    Json(req): Json<SyncSubtitleReq>,
) -> Response {
    let source = match source_str.as_str() {
        "jf" => dm::Source::Jellyfin,
        "trex" => dm::Source::Trex,
        _ => return json_err(StatusCode::BAD_REQUEST, "invalid source"),
    };
    let kind = match kind_str.as_str() {
        "movie" => dm::Kind::Movie,
        "episode" => dm::Kind::Episode,
        _ => return json_err(StatusCode::BAD_REQUEST, "invalid kind"),
    };

    if state.sample {
        return Json(SyncSubtitleResp {
            status: "unavailable".into(),
            message: "Subtitle sync is unavailable in sample mode".into(),
            url: None,
            offset_secs: 0.0,
            scale: 1.0,
            confidence: 0.0,
        })
        .into_response();
    }

    let vtt = match crate::stream::fetch_internal_subtitle_vtt(&state, &req.url).await {
        Ok(v) => v,
        Err((status, msg)) => return json_err(status, msg),
    };

    let cues = crate::subsync::parse_vtt_cues(&vtt);
    if cues.len() < 5 {
        return Json(SyncSubtitleResp {
            status: "error".into(),
            message: "Subtitle has too few cues to sync".into(),
            url: None,
            offset_secs: 0.0,
            scale: 1.0,
            confidence: 0.0,
        })
        .into_response();
    }

    let item_ref = dm::ItemRef::new(source, kind, &id);
    let target = {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        state.refresh_indices_if_changed(&store);
        store.play_target(ProfileId::DEFAULT, &item_ref)
    };
    let target = match target {
        Ok(Some(t)) => t,
        Ok(None) => return json_err(StatusCode::NOT_FOUND, "item not found"),
        Err(e) => {
            eprintln!("ember-web: sync_subtitle play_target: {e}");
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, "store read failed");
        }
    };

    let (stream_url, auth_header): (String, Option<String>) = match source {
        dm::Source::Jellyfin => {
            let Some(jf) = &state.jellyfin else {
                return Json(SyncSubtitleResp {
                    status: "unavailable".into(),
                    message: "Jellyfin is not configured".into(),
                    url: None,
                    offset_secs: 0.0,
                    scale: 1.0,
                    confidence: 0.0,
                })
                .into_response();
            };
            (jf.stream_url(&id), Some(jf.auth_header()))
        }
        dm::Source::Trex => {
            let Some(xtream) = &state.xtream else {
                return Json(SyncSubtitleResp {
                    status: "unavailable".into(),
                    message: "Trex is not configured".into(),
                    url: None,
                    offset_secs: 0.0,
                    scale: 1.0,
                    confidence: 0.0,
                })
                .into_response();
            };
            (
                xtream.vod_url(target.item.kind, &target.item.id, &target.ext),
                None,
            )
        }
    };

    let duration_secs = (target.duration_secs > 0).then_some(target.duration_secs as f64);
    let (win_start, win_dur) =
        crate::subsync::choose_analysis_window(req.position_secs, duration_secs);

    let pcm = match crate::subsync::extract_audio_pcm(
        &stream_url,
        auth_header.as_deref(),
        win_start,
        win_dur,
        Duration::from_secs(35),
    )
    .await
    {
        Ok(buf) => buf,
        Err(e) => {
            eprintln!("ember-web: sync_subtitle audio: {}", state.scrub(&e));
            return Json(SyncSubtitleResp {
                status: "error".into(),
                message: state.scrub(&e),
                url: None,
                offset_secs: 0.0,
                scale: 1.0,
                confidence: 0.0,
            })
            .into_response();
        }
    };

    let alignment = tokio::task::spawn_blocking(move || {
        let activity = crate::subsync::pcm_to_speech_activity(&pcm);
        crate::subsync::align_cues_to_activity(
            &activity,
            win_start,
            &cues,
            crate::subsync::MAX_SHIFT_SECS,
        )
    })
    .await
    .ok()
    .flatten();

    let Some(alignment) = alignment else {
        return Json(SyncSubtitleResp {
            status: "error".into(),
            message: "Could not align subtitle to audio".into(),
            url: None,
            offset_secs: 0.0,
            scale: 1.0,
            confidence: 0.0,
        })
        .into_response();
    };

    if alignment.confidence < crate::subsync::MIN_CONFIDENCE {
        return Json(SyncSubtitleResp {
            status: "error".into(),
            message: "Low confidence — try manual delay".into(),
            url: None,
            offset_secs: alignment.offset_secs,
            scale: alignment.scale,
            confidence: alignment.confidence,
        })
        .into_response();
    }

    if alignment.is_already_synced() {
        return Json(SyncSubtitleResp {
            status: "already_synced".into(),
            message: alignment.summary_message(),
            url: None,
            offset_secs: alignment.offset_secs,
            scale: alignment.scale,
            confidence: alignment.confidence,
        })
        .into_response();
    }

    let synced_vtt = crate::subsync::transform_vtt(&vtt, alignment.scale, alignment.offset_secs);
    let token = {
        let mut cache = state.synced_subs.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(synced_vtt)
    };

    Json(SyncSubtitleResp {
        status: "synced".into(),
        message: alignment.summary_message(),
        url: Some(format!("/stream/sub-synced/{token}")),
        offset_secs: alignment.offset_secs,
        scale: alignment.scale,
        confidence: alignment.confidence,
    })
    .into_response()
}

// ------------------------------------------------------------------ /api/art/{token}

pub async fn art(State(state): State<Arc<AppState>>, Path(token): Path<String>) -> Response {
    let target = {
        let reg = state.art.lock().unwrap_or_else(|e| e.into_inner());
        reg.get(&token)
    };
    let Some(target) = target else {
        return StatusCode::NOT_FOUND.into_response();
    };
    serve_art(
        target,
        &state.api_http,
        &state.sync_art_dir,
        &state.ui_art_dir,
        &state.secrets,
    )
    .await
}

// ------------------------------------------------------------------ Mutations & System

pub async fn progress(
    State(state): State<Arc<AppState>>,
    ActiveProfile(profile): ActiveProfile,
    Json(body): Json<ProgressReq>,
) -> Response {
    let pos = body.position_secs.max(0.0) as i64;
    let total = body.duration_secs.max(0.0) as i64;
    if state.sample {
        let mut s = state.sample_state.lock().unwrap_or_else(|e| e.into_inner());
        s.record_progress(
            profile,
            &body.source,
            &body.kind,
            &body.id,
            (pos, total),
            body.finished,
        );
        return Json(OkDto { ok: true }).into_response();
    }
    let (Some(source), Some(kind)) = (
        dm::Source::parse(&body.source),
        dm::Kind::parse(&body.kind),
    ) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid source or kind");
    };
    let item_ref = dm::ItemRef::new(source, kind, body.id.clone());

    // Local history for both sources; mark_finished must be the last write (record_progress
    // recomputes `finished` from the position).
    let res = {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store
            .record_progress(profile, &item_ref, pos, total)
            .and_then(|_| {
                if body.finished {
                    store.mark_finished(profile, &item_ref)
                } else {
                    Ok(())
                }
            })
    };
    if let Err(e) = res {
        eprintln!("ember-web: record_progress: {e}");
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "store write failed");
    }

    // Jellyfin session reports keep its transcode sessions alive.
    if source == dm::Source::Jellyfin && !state.no_report {
        if let Some(jf) = state.jellyfin.clone() {
            let report = PlaybackReport {
                item_id: body.id.clone(),
                position_secs: body.position_secs.max(0.0),
                paused: body.paused,
                play_session_id: if body.play_session_id.is_empty() {
                    state.next_play_session_id()
                } else {
                    body.play_session_id.clone()
                },
            };
            let res = match body.event.to_ascii_lowercase().as_str() {
                "start" => jf.report_start(&report).await,
                "stop" | "stopped" => jf.report_stopped(&report).await,
                _ => jf.report_progress(&report).await,
            };
            if let Err(e) = res {
                eprintln!(
                    "ember-web: jellyfin playback report failed: {}",
                    state.scrub(&e.to_string())
                );
            }
        }
    }
    Json(OkDto { ok: true }).into_response()
}

pub async fn watched(
    State(state): State<Arc<AppState>>,
    ActiveProfile(profile): ActiveProfile,
    Json(body): Json<WatchedReq>,
) -> Response {
    if state.sample {
        let mut s = state.sample_state.lock().unwrap_or_else(|e| e.into_inner());
        s.set_watched(profile, &body.source, &body.kind, &body.id, body.watched);
        return Json(OkDto { ok: true }).into_response();
    }
    let (Some(source), Some(kind)) = (
        dm::Source::parse(&body.source),
        dm::Kind::parse(&body.kind),
    ) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid source or kind");
    };
    let item_ref = dm::ItemRef::new(source, kind, body.id.clone());
    let res = {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.mark_watched(profile, &item_ref, body.watched)
    };
    if let Err(e) = res {
        eprintln!("ember-web: mark_watched: {e}");
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "store write failed");
    }
    if sync_played_remotely(profile, source) && !state.no_report {
        if let Some(jf) = state.jellyfin.clone() {
            if let Err(e) = jf.set_played(&body.id, body.watched).await {
                eprintln!(
                    "ember-web: jellyfin set_played failed: {}",
                    state.scrub(&e.to_string())
                );
            }
        }
    }
    Json(OkDto { ok: true }).into_response()
}

pub async fn mylist(
    State(state): State<Arc<AppState>>,
    ActiveProfile(profile): ActiveProfile,
    Json(body): Json<MyListReq>,
) -> Response {
    if state.sample {
        let mut s = state.sample_state.lock().unwrap_or_else(|e| e.into_inner());
        let in_my_list = s.toggle_my_list(profile, &body.source, &body.kind, &body.id);
        return Json(MyListResDto { in_my_list }).into_response();
    }
    let (Some(source), Some(kind)) = (
        dm::Source::parse(&body.source),
        dm::Kind::parse(&body.kind),
    ) else {
        return json_err(StatusCode::BAD_REQUEST, "invalid source or kind");
    };
    let item_ref = dm::ItemRef::new(source, kind, body.id);
    let res = {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.toggle_my_list(profile, &item_ref)
    };
    match res {
        Ok(in_my_list) => Json(MyListResDto { in_my_list }).into_response(),
        Err(e) => {
            eprintln!("ember-web: toggle_my_list: {e}");
            json_err(StatusCode::INTERNAL_SERVER_ERROR, "store write failed")
        }
    }
}

// ------------------------------------------------------------------ /api/profiles

fn profile_err(e: ProfileError) -> Response {
    match e {
        ProfileError::NotFound => json_err(StatusCode::NOT_FOUND, "not_found"),
        ProfileError::InvalidName => json_err(StatusCode::BAD_REQUEST, "invalid_name"),
        ProfileError::InvalidPin => json_err(StatusCode::BAD_REQUEST, "invalid_pin"),
        ProfileError::InvalidSubtitleLang => {
            json_err(StatusCode::BAD_REQUEST, "invalid_subtitle_lang")
        }
        ProfileError::CannotDeleteDefault => {
            json_err(StatusCode::CONFLICT, "cannot_delete_default")
        }
    }
}

fn store_profile_err(e: StoreError) -> Response {
    match ProfileError::of(&e) {
        Some(pe) => profile_err(pe),
        None => {
            eprintln!("ember-web: profiles: {e}");
            json_err(StatusCode::INTERNAL_SERVER_ERROR, "store write failed")
        }
    }
}

/// Runs a profile operation against the sample profiles or the store, mapping errors to
/// JSON responses.
fn with_profiles<T>(
    state: &AppState,
    in_sample: impl FnOnce(&mut SampleState) -> Result<T, ProfileError>,
    in_store: impl FnOnce(&mut Store) -> Result<T, StoreError>,
) -> Result<T, Response> {
    if state.sample {
        let mut s = state.sample_state.lock().unwrap_or_else(|e| e.into_inner());
        in_sample(&mut s).map_err(profile_err)
    } else {
        let mut store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        in_store(&mut store).map_err(store_profile_err)
    }
}

/// Path `{id}` of a profile route; anything but a number is an unknown profile.
fn path_profile(id: &str) -> Result<ProfileId, Response> {
    id.parse::<i64>()
        .map(ProfileId)
        .map_err(|_| profile_err(ProfileError::NotFound))
}

fn json_body<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, Response> {
    body.map(|Json(b)| b)
        .map_err(|e| json_err(StatusCode::BAD_REQUEST, &format!("bad_request: {}", e.body_text())))
}

fn palette_index(color: i64) -> u8 {
    color.rem_euclid(ember_data::store::PROFILE_COLORS.len() as i64) as u8
}

fn ok_or_response<T>(r: Result<T, Response>, f: impl FnOnce(T) -> Response) -> Response {
    match r {
        Ok(v) => f(v),
        Err(resp) => resp,
    }
}

pub async fn profiles(State(state): State<Arc<AppState>>) -> Response {
    let res = with_profiles(&state, |s| Ok(s.profiles()), |store| store.profiles());
    ok_or_response(res, |list| {
        Json(list.iter().map(ProfileDto::from).collect::<Vec<_>>()).into_response()
    })
}

pub async fn create_profile(
    State(state): State<Arc<AppState>>,
    body: Result<Json<CreateProfileReq>, JsonRejection>,
) -> Response {
    let body = match json_body(body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let subtitle_lang = match body.subtitle_lang.as_deref() {
        Some(raw) => match dm::SubtitleLang::parse(raw) {
            Some(l) => Some(l),
            None => return profile_err(ProfileError::InvalidSubtitleLang),
        },
        None => None,
    };
    let res = with_profiles(
        &state,
        |s| {
            let color = body
                .color
                .map(palette_index)
                .unwrap_or_else(|| palette_index(s.profiles().len() as i64));
            let p = s.create_profile(&body.name, color)?;
            if let Some(lang) = subtitle_lang {
                s.set_profile_subtitle_lang(p.id, lang)?;
                return s.profile(p.id).ok_or(ProfileError::NotFound);
            }
            Ok(p)
        },
        |store| {
            let color = match body.color {
                Some(c) => palette_index(c),
                None => palette_index(store.profiles()?.len() as i64),
            };
            let p = store.create_profile(&body.name, color)?;
            if let Some(lang) = subtitle_lang {
                store.set_profile_subtitle_lang(p.id, lang)?;
                return store.profile(p.id)?.ok_or_else(not_found_store_err);
            }
            Ok(p)
        },
    );
    ok_or_response(res, |p| {
        (StatusCode::CREATED, Json(ProfileDto::from(&p))).into_response()
    })
}

pub async fn update_profile(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Result<Json<UpdateProfileReq>, JsonRejection>,
) -> Response {
    let id = match path_profile(&id) {
        Ok(id) => id,
        Err(r) => return r,
    };
    let body = match json_body(body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    // Validate everything before the first write, so a bad name or language changes nothing.
    if body
        .name
        .as_deref()
        .is_some_and(|n| ember_data::store::normalize_profile_name(n).is_none())
    {
        return profile_err(ProfileError::InvalidName);
    }
    let subtitle_lang = match body.subtitle_lang.as_deref() {
        Some(raw) => match dm::SubtitleLang::parse(raw) {
            Some(l) => Some(l),
            None => return profile_err(ProfileError::InvalidSubtitleLang),
        },
        None => None,
    };
    let color = body.color.map(palette_index);
    let res = with_profiles(
        &state,
        |s| {
            s.profile(id).ok_or(ProfileError::NotFound)?;
            if let Some(name) = &body.name {
                s.rename_profile(id, name)?;
            }
            if let Some(c) = color {
                s.set_profile_color(id, c)?;
            }
            if let Some(on) = body.autoplay {
                s.set_profile_autoplay(id, on)?;
            }
            if let Some(lang) = subtitle_lang {
                s.set_profile_subtitle_lang(id, lang)?;
            }
            s.profile(id).ok_or(ProfileError::NotFound)
        },
        |store| {
            if store.profile(id)?.is_none() {
                return Err(not_found_store_err());
            }
            if let Some(name) = &body.name {
                store.rename_profile(id, name)?;
            }
            if let Some(c) = color {
                store.set_profile_color(id, c)?;
            }
            if let Some(on) = body.autoplay {
                store.set_profile_autoplay(id, on)?;
            }
            if let Some(lang) = subtitle_lang {
                store.set_profile_subtitle_lang(id, lang)?;
            }
            store.profile(id)?.ok_or_else(not_found_store_err)
        },
    );
    ok_or_response(res, |p| Json(ProfileDto::from(&p)).into_response())
}

/// A store error carrying [`ProfileError::NotFound`] (what the store itself returns).
fn not_found_store_err() -> StoreError {
    StoreError::ToSqlConversionFailure(Box::new(ProfileError::NotFound))
}

/// Outcome of a PIN check: `Ok(false)` is a wrong PIN.
fn pin_result(res: Result<bool, Response>) -> Response {
    match res {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => json_err(StatusCode::FORBIDDEN, "wrong_pin"),
        Err(r) => r,
    }
}

pub async fn set_profile_pin(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Result<Json<SetPinReq>, JsonRejection>,
) -> Response {
    let id = match path_profile(&id) {
        Ok(id) => id,
        Err(r) => return r,
    };
    let body = match json_body(body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let new_pin = (!body.pin.is_empty()).then_some(body.pin.as_str());
    let current = body.current.as_deref().unwrap_or("");
    // Changing or removing a PIN requires the current one (no PIN: always passes).
    let res = with_profiles(
        &state,
        |s| {
            if !s.check_profile_pin(id, current)? {
                return Ok(false);
            }
            s.set_profile_pin(id, new_pin)?;
            Ok(true)
        },
        |store| {
            if !store.check_profile_pin(id, current)? {
                return Ok(false);
            }
            store.set_profile_pin(id, new_pin)?;
            Ok(true)
        },
    );
    pin_result(res)
}

pub async fn unlock_profile(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Result<Json<UnlockReq>, JsonRejection>,
) -> Response {
    let id = match path_profile(&id) {
        Ok(id) => id,
        Err(r) => return r,
    };
    let body = match json_body(body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let res = with_profiles(
        &state,
        |s| s.check_profile_pin(id, &body.pin),
        |store| store.check_profile_pin(id, &body.pin),
    );
    pin_result(res)
}

pub async fn delete_profile(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let id = match path_profile(&id) {
        Ok(id) => id,
        Err(r) => return r,
    };
    let res = with_profiles(&state, |s| s.delete_profile(id), |store| store.delete_profile(id));
    ok_or_response(res, |()| StatusCode::NO_CONTENT.into_response())
}

pub async fn system_info(State(state): State<Arc<AppState>>) -> Response {
    let last_sync = if state.sample {
        None
    } else {
        let store = state.store.lock().unwrap_or_else(|e| e.into_inner());
        store.last_sync().ok().flatten()
    };
    Json(system::info(last_sync)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(uri: &str) -> Result<Option<ProfileId>, ()> {
        profile_param(&uri.parse().unwrap())
    }

    #[test]
    fn profile_param_parses_only_the_profile_key() {
        assert_eq!(param("/api/home"), Ok(None));
        assert_eq!(param("/api/jellyfin?kind=show&sort=title"), Ok(None));
        assert_eq!(param("/api/home?profile=2"), Ok(Some(ProfileId(2))));
        assert_eq!(
            param("/api/jellyfin?kind=movie&profile=3&limit=5"),
            Ok(Some(ProfileId(3)))
        );
        assert_eq!(param("/api/home?profile="), Err(()));
        assert_eq!(param("/api/home?profile=abc"), Err(()));
        assert_eq!(param("/api/home?profile=1&profile=2"), Err(()));
    }

    #[test]
    fn only_the_owner_profile_syncs_jellyfin_played() {
        assert!(sync_played_remotely(ProfileId::DEFAULT, dm::Source::Jellyfin));
        assert!(!sync_played_remotely(ProfileId(2), dm::Source::Jellyfin));
        assert!(!sync_played_remotely(ProfileId::DEFAULT, dm::Source::Trex));
    }
}
