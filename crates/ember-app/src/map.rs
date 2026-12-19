//! ember-data rows -> ember-ui view models (and Home's). Every conversion between the two
//! crates lives here, so API drift on either side touches one file. Image fields go through
//! [`Art::resolve`]: the renderer only draws local files.

use ember_data::model as dm;
use ember_data::model::ProfileId;
use ember_data::store::Store;
use ember_ui::info::{EpisodeView, InfoView, NextUp, Person, Ratings, SeasonView};
use ember_ui::jellyfin::wall::{Poster, Tag};
use ember_ui::jellyfin::JellyfinData;
use ember_ui::live::{Category as LiveCategory, Channel as LiveChannel, GroupModel, LiveModel};
use ember_ui::trex::{Category as TrexCategory, TrexData, TrexTab};
use ember_ui::{ItemRef, Kind, Source};

use crate::art::Art;
use crate::sample::{self, HomeData};

type Res<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

// ---- identities --------------------------------------------------------------------

pub fn ui_ref(r: &dm::ItemRef) -> ItemRef {
    ItemRef {
        source: match r.source {
            dm::Source::Jellyfin => Source::Jellyfin,
            dm::Source::Trex => Source::Trex,
        },
        kind: match r.kind {
            dm::Kind::Movie => Kind::Movie,
            dm::Kind::Show => Kind::Show,
            dm::Kind::Episode => Kind::Episode,
        },
        id: r.id.clone(),
    }
}

/// `None` for what ember-data has no row for (live channels, seasons).
pub fn data_ref(r: &ItemRef) -> Option<dm::ItemRef> {
    let source = match r.source {
        Source::Jellyfin => dm::Source::Jellyfin,
        Source::Trex => dm::Source::Trex,
        Source::Live => return None,
    };
    let kind = match r.kind {
        Kind::Movie => dm::Kind::Movie,
        Kind::Show => dm::Kind::Show,
        Kind::Episode => dm::Kind::Episode,
        Kind::Season | Kind::Channel => return None,
    };
    Some(dm::ItemRef::new(source, kind, r.id.clone()))
}

pub fn data_kind(k: Kind) -> dm::Kind {
    if k == Kind::Show {
        dm::Kind::Show
    } else {
        dm::Kind::Movie
    }
}

// ---- Home ------------------------------------------------------------------------------

pub fn home(h: &dm::Home, art: &mut Art) -> HomeData {
    let spots = h
        .spotlight
        .iter()
        .map(|s| sample::Spot {
            title: s.title.clone(),
            meta: s.meta.clone(),
            imdb: s.ratings.imdb.clone(),
            rt: s.ratings.rt.clone(),
            aud: s.ratings.aud.clone(),
            fileinfo: s.fileinfo.clone(),
            plot: s.plot.clone(),
            source: match s.item.source {
                dm::Source::Jellyfin => sample::Source::Jellyfin,
                dm::Source::Trex => sample::Source::Trex,
            },
            bg: art.resolve(&s.backdrop),
            logo: art.resolve(&s.logo),
            item: Some(ui_ref(&s.item)),
        })
        .collect();
    let rows = h
        .rows
        .iter()
        .filter(|r| !r.items.is_empty())
        .map(|r| sample::Row {
            title: r.title.clone(),
            kind: match r.kind {
                dm::RowKind::Landscape => sample::RowKind::Landscape,
                dm::RowKind::Poster => sample::RowKind::Poster,
            },
            items: r
                .items
                .iter()
                .enumerate()
                .map(|(i, c)| sample::Item {
                    title: c.title.clone(),
                    sub: c.sub.clone(),
                    image: art.resolve(&c.image),
                    progress: c.progress,
                    watched: c.watched,
                    item: Some(ui_ref(&c.item)),
                    // Play/Pause on a card resumes it (the position comes from the store
                    // when playback starts).
                    play: (c.item.kind != dm::Kind::Show).then(|| (ui_ref(&c.item), None)),
                    rank: r.id.ends_with("_trend").then_some(i as u32 + 1),
                })
                .collect(),
        })
        .collect();
    HomeData { spots, rows }
}

// ---- walls -----------------------------------------------------------------------------

pub fn poster(c: &dm::Card, art: &mut Art, tag: Tag) -> Poster {
    Poster {
        item: ui_ref(&c.item),
        title: c.title.clone(),
        image: art.resolve(&c.image),
        watched: c.watched,
        tag,
    }
}

/// Newest added first; the 8 newest unwatched carry the NEW tag (as the skin does).
pub fn jellyfin(store: &Store, profile: ProfileId, art: &mut Art) -> Res<JellyfinData> {
    let wall = |kind, art: &mut Art| -> Res<Vec<Poster>> {
        let cards = store
            .jellyfin_wall(profile, kind, dm::WallSort::DateAdded)
            .map_err(err)?;
        Ok(cards
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let tag = if i < 8 && !c.watched {
                    Tag::New
                } else {
                    Tag::None
                };
                poster(c, art, tag)
            })
            .collect())
    };
    Ok(JellyfinData {
        movies: wall(dm::Kind::Movie, art)?,
        shows: wall(dm::Kind::Show, art)?,
        sort_label: "Newest added first".into(),
    })
}

pub fn trex(store: &Store, profile: ProfileId, art: &mut Art) -> Res<TrexData> {
    let tab = |kind, art: &mut Art| -> Res<TrexTab> {
        let rows = store.trex_browse(profile, kind).map_err(err)?;
        let row = |id: &str, art: &mut Art, ranked: bool| -> Vec<Poster> {
            rows.iter()
                .find(|r| r.id == id)
                .map(|r| {
                    r.items
                        .iter()
                        .enumerate()
                        .map(|(i, c)| {
                            let tag = if ranked {
                                Tag::Rank(i as u32 + 1)
                            } else {
                                Tag::None
                            };
                            poster(c, art, tag)
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        Ok(TrexTab {
            new: row("trex_new", art, false),
            trending: row("trex_trending", art, true),
            categories: store
                .trex_categories(kind)
                .map_err(err)?
                .into_iter()
                .map(|c| TrexCategory {
                    id: c.id,
                    name: c.name,
                })
                .collect(),
            years: store.trex_years(kind).map_err(err)?,
        })
    };
    Ok(TrexData {
        movies: tab(dm::Kind::Movie, art)?,
        shows: tab(dm::Kind::Show, art)?,
        vod_label: "Trex".into(),
    })
}

/// One page of a Trex search/filter, straight from SQLite.
pub fn trex_page(
    store: &Store,
    profile: ProfileId,
    q: &ember_ui::trex::TrexQuery,
    art: &mut Art,
) -> Res<(usize, Vec<Poster>)> {
    let mut dq = dm::TrexQuery::new(data_kind(q.kind));
    dq.text = q.text.clone();
    dq.category = q.category.clone();
    dq.year = q.year;
    dq.offset = q.offset;
    dq.limit = q.limit;
    let t0 = std::time::Instant::now();
    let page = store.trex_search(profile, &dq).map_err(err)?;
    let t1 = std::time::Instant::now();
    let items = page
        .items
        .iter()
        .map(|c| poster(c, art, Tag::None))
        .collect();
    if crate::latency::enabled() {
        eprintln!(
            "latency: trex page offset {} items {} of {}: search {:.1} ms, art {:.1} ms",
            q.offset,
            page.items.len(),
            page.total,
            (t1 - t0).as_secs_f64() * 1e3,
            t1.elapsed().as_secs_f64() * 1e3
        );
    }
    Ok((page.total as usize, items))
}

// ---- Live TV ---------------------------------------------------------------------------

/// Unix time now.
pub fn unix_now() -> i64 {
    ember_data::store::now()
}

/// Channels with the programme on now from the guide (empty where there is none).
fn channels(store: &Store, list: &[dm::Channel], art: &mut Art) -> Vec<LiveChannel> {
    let ids: Vec<i64> = list.iter().map(|c| c.stream_id).collect();
    let guide = store.epg_now_next(&ids, unix_now()).unwrap_or_else(|e| {
        eprintln!("ember: guide: {e}");
        Vec::new()
    });
    list.iter()
        .enumerate()
        .map(|(i, c)| {
            let image = c.picon.clone().unwrap_or_else(|| c.icon.clone());
            let now = guide
                .get(i)
                .and_then(|n| n.now.as_ref())
                .map(|p| p.title.clone())
                .unwrap_or_default();
            LiveChannel {
                id: c.stream_id.to_string(),
                num: c.num,
                name: c.name.clone(),
                picon: art.resolve(&image),
                live: true,
                now,
            }
        })
        .collect()
}

/// When the guide answer for these channels changes next (a programme ends or starts).
pub fn guide_until(store: &Store, ids: &[i64]) -> Option<i64> {
    let list = store.epg_now_next(ids, unix_now()).ok()?;
    ember_data::epg::valid_until(&list)
}

/// The programme on now for one channel: (title, `21:00 – 22:00`, end as unix time).
pub fn on_now(store: &Store, stream_id: i64) -> Option<(String, String, i64)> {
    let n = store.epg_now_next(&[stream_id], unix_now()).ok()?;
    let p = n.into_iter().next()?.now?;
    Some((p.title.clone(), p.span(), p.stop))
}

pub fn live(store: &Store, art: &mut Art) -> Res<LiveModel> {
    let favs = store.live_favourites().map_err(err)?;
    Ok(LiveModel {
        favourites: channels(store, &favs, art),
        categories: store
            .live_groups()
            .map_err(err)?
            .into_iter()
            .map(|g| LiveCategory {
                logos: g.logos.iter().map(|l| art.resolve(l)).collect(),
                id: g.id,
                name: g.name,
                count: g.count,
            })
            .collect(),
    })
}

/// The group id for the category name the Live page reports (`Route::LiveGroup`).
pub fn live_group_id(store: &Store, name: &str) -> Res<Option<String>> {
    Ok(store
        .live_groups()
        .map_err(err)?
        .into_iter()
        .find(|g| g.name == name || g.id == name)
        .map(|g| g.id))
}

pub fn live_group(store: &Store, id: &str, name: &str, art: &mut Art) -> Res<GroupModel> {
    Ok(GroupModel {
        name: name.to_string(),
        channels: channels(store, &store.live_channels(id).map_err(err)?, art),
    })
}

/// Channels for the OSD quick list.
pub fn osd_channels(chs: &[LiveChannel]) -> Vec<ember_ui::osd::Channel> {
    chs.iter()
        .map(|c| ember_ui::osd::Channel {
            item: ItemRef {
                source: Source::Live,
                kind: Kind::Channel,
                id: c.id.clone(),
            },
            number: if c.num > 0 {
                c.num.to_string()
            } else {
                String::new()
            },
            name: c.name.clone(),
            now: c.now.clone(),
            logo: c.picon.clone(),
        })
        .collect()
}

// ---- Info ------------------------------------------------------------------------------

fn episode_view(e: &dm::Episode, art: &mut Art) -> EpisodeView {
    EpisodeView {
        item: ui_ref(&e.item),
        season: e.season,
        episode: e.episode,
        title: e.title.clone(),
        thumb: art.resolve(&e.thumb),
        duration_secs: e.duration_secs,
        watched: e.watched,
        resume_secs: e.resume_secs,
        progress: e.progress,
    }
}

fn is_crew(role: &str) -> bool {
    matches!(role, "Director" | "Created by" | "Creator" | "Writer")
}

pub fn info(
    store: &Store,
    profile: ProfileId,
    item: &ItemRef,
    art: &mut Art,
) -> Res<Option<(InfoView, bool)>> {
    let Some(r) = data_ref(item) else {
        return Ok(None);
    };
    let Some(d) = store.details(profile, &r).map_err(err)? else {
        return Ok(None);
    };
    let mut seasons = Vec::new();
    let mut next_up = None;
    if d.item.kind == dm::Kind::Show {
        for &n in &d.seasons {
            let eps = store.episodes(profile, &d.item, n).map_err(err)?;
            if let Some(p) = &d.play {
                if let Some(e) = eps.iter().find(|e| &e.item == p) {
                    next_up = Some(NextUp {
                        item: ui_ref(&e.item),
                        season: e.season,
                        episode: e.episode,
                        resume_secs: e.resume_secs,
                    });
                }
            }
            seasons.push(SeasonView {
                number: n,
                label: if n == 0 {
                    "Specials".into()
                } else {
                    format!("Season {n}")
                },
                episodes: eps.iter().map(|e| episode_view(e, art)).collect(),
            });
        }
    }
    let crew = |roles: &[&str]| -> Vec<&dm::Person> {
        d.cast
            .iter()
            .filter(|p| roles.contains(&p.role.as_str()))
            .collect()
    };
    let crew_line = [
        ("Created by", crew(&["Created by", "Creator"])),
        ("Directed by", crew(&["Director"])),
        ("Written by", crew(&["Writer"])),
    ]
    .iter()
    .filter(|(_, ps)| !ps.is_empty())
    .map(|(label, ps)| format!("{label} {}", join_names(ps)))
    .collect::<Vec<_>>()
    .join("  ·  ");
    let cast = d
        .cast
        .iter()
        .filter(|p| !is_crew(&p.role))
        .map(|p| Person {
            name: p.name.clone(),
            role: p.role.clone(),
            image: art.resolve(&p.image),
        })
        .collect();
    let view = InfoView {
        item: ui_ref(&d.item),
        title: d.title.clone(),
        year: d.year,
        runtime_mins: d.runtime_mins,
        genres: d.genres.clone(),
        ratings: Ratings {
            imdb: d.ratings.imdb.clone(),
            rt: d.ratings.rt.clone(),
            aud: d.ratings.aud.clone(),
        },
        fileinfo: d.fileinfo.clone(),
        plot: d.plot.clone(),
        backdrop: art.resolve(&d.backdrop),
        logo: art.resolve(&d.logo),
        poster: art.resolve(&d.poster),
        watched: d.watched,
        resume_secs: d.resume_secs,
        in_my_list: d.in_my_list,
        next_up,
        seasons,
        crew: crew_line,
        cast,
    };
    Ok(Some((view, d.stale)))
}

fn join_names(ps: &[&dm::Person]) -> String {
    let names: Vec<&str> = ps.iter().take(2).map(|p| p.name.as_str()).collect();
    names.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs_round_trip() {
        let d = dm::ItemRef::trex(dm::Kind::Episode, "42");
        let u = ui_ref(&d);
        assert_eq!(
            (u.source, u.kind, u.id.as_str()),
            (Source::Trex, Kind::Episode, "42")
        );
        assert_eq!(data_ref(&u), Some(d));
        let live = ItemRef {
            source: Source::Live,
            kind: Kind::Channel,
            id: "7".into(),
        };
        assert_eq!(data_ref(&live), None);
    }

    #[test]
    fn empty_store_maps_to_empty_views() {
        let store = Store::open_in_memory().unwrap();
        let mut art = Art::offline();
        let h = store.home(ProfileId::DEFAULT).unwrap();
        let home = home(&h, &mut art);
        assert!(home.spots.is_empty());
        assert!(jellyfin(&store, ProfileId::DEFAULT, &mut art)
            .unwrap()
            .movies
            .is_empty());
        assert!(trex(&store, ProfileId::DEFAULT, &mut art)
            .unwrap()
            .movies
            .new
            .is_empty());
        assert!(live(&store, &mut art).unwrap().favourites.is_empty());
        let none = ItemRef {
            source: Source::Trex,
            kind: Kind::Movie,
            id: "1".into(),
        };
        assert!(info(&store, ProfileId::DEFAULT, &none, &mut art)
            .unwrap()
            .is_none());
    }
}
