//! Turns Xtream `player_api.php` listings into catalogue rows, with the nightly indexer's
//! rules (`trexindex.py`): language-prefix category filter, title/year cleanup, CAM and 4K
//! ranking, and the sanity check that keeps a broken provider response from replacing a good
//! catalogue.

use crate::store::write::{LiveChannelRow, TrexCatalogue, TrexMovieRow, TrexSeriesRow};
use crate::text::{cat_name, is_cam, match_key, norm, prefix_re, title_of, tmdb_id, year_of};
use regex_lite::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

fn num_i64(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<f64>().ok().map(|f| f as i64),
        _ => None,
    }
}

fn num_f64(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

fn id_str(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// A category picked for indexing.
#[derive(Clone, Debug, PartialEq)]
pub struct WantedCategory {
    pub id: String,
    pub name: String,
    pub raw: String,
}

/// Builds a [`TrexCatalogue`] category by category.
pub struct CatalogueBuilder {
    rx: Option<Regex>,
    cam_cats: HashSet<String>,
    categories: Vec<(String, String, String, String)>,
    movies: HashMap<i64, TrexMovieRow>,
    series: HashMap<i64, TrexSeriesRow>,
    /// Categories whose listing failed or was malformed.
    pub failed: usize,
}

impl CatalogueBuilder {
    pub fn new(lang_prefix: &str, cam_categories: &[String]) -> CatalogueBuilder {
        CatalogueBuilder {
            rx: prefix_re(lang_prefix),
            cam_cats: cam_categories
                .iter()
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty())
                .collect(),
            categories: Vec::new(),
            movies: HashMap::new(),
            series: HashMap::new(),
            failed: 0,
        }
    }

    /// Categories of a `get_vod_categories` / `get_series_categories` response that match the
    /// language prefix (all of them when it is blank).
    pub fn wanted(&self, raw: &Value) -> Vec<WantedCategory> {
        let Some(list) = raw.as_array() else {
            return Vec::new();
        };
        list.iter()
            .filter_map(|c| {
                let id = id_str(c.get("category_id"))?;
                let raw = s(c, "category_name").trim().to_string();
                if let Some(rx) = &self.rx {
                    if !rx.is_match(&raw) {
                        return None;
                    }
                }
                let name = cat_name(&raw, self.rx.as_ref());
                Some(WantedCategory {
                    name: if name.is_empty() { id.clone() } else { name },
                    id,
                    raw,
                })
            })
            .collect()
    }

    fn cat_pref(&self, cat: &WantedCategory) -> i64 {
        if self.cam_cats.contains(&cat.id) || is_cam(&cat.raw) {
            2
        } else if cat.raw.to_uppercase().contains("4K") {
            1
        } else {
            0
        }
    }

    /// Adds one `get_vod_streams&category_id=…` listing (`None`: the request failed).
    pub fn add_movies(&mut self, cat: &WantedCategory, rows: Option<&Value>) {
        self.categories.push((
            "movie".into(),
            cat.id.clone(),
            cat.name.clone(),
            cat.raw.clone(),
        ));
        let Some(list) = rows.and_then(|r| r.as_array()) else {
            self.failed += 1;
            return;
        };
        let cpref = self.cat_pref(cat);
        for m in list {
            let Some(sid) = num_i64(m.get("stream_id")) else {
                continue;
            };
            let name = s(m, "name");
            let pref = if is_cam(name) { 2 } else { cpref };
            let entry = self.movies.entry(sid).or_insert_with(|| {
                let t = title_of(name, self.rx.as_ref());
                TrexMovieRow {
                    stream_id: sid,
                    norm: norm(&t),
                    mkey: match_key(&t),
                    year: year_of(&[name]),
                    tmdb: m.get("tmdb").and_then(tmdb_id),
                    rating: num_f64(m.get("rating")),
                    icon: s(m, "stream_icon").to_string(),
                    added: num_i64(m.get("added")).unwrap_or(0),
                    ext: Some(s(m, "container_extension"))
                        .filter(|e| !e.is_empty())
                        .unwrap_or("mp4")
                        .to_string(),
                    name: name.to_string(),
                    pref: 0,
                    categories: Vec::new(),
                    title: t,
                }
            });
            entry.pref = entry.pref.max(pref);
            if !entry.categories.contains(&cat.id) {
                entry.categories.push(cat.id.clone());
            }
        }
    }

    /// Adds one `get_series&category_id=…` listing (`None`: the request failed).
    pub fn add_series(&mut self, cat: &WantedCategory, rows: Option<&Value>) {
        self.categories.push((
            "show".into(),
            cat.id.clone(),
            cat.name.clone(),
            cat.raw.clone(),
        ));
        let Some(list) = rows.and_then(|r| r.as_array()) else {
            self.failed += 1;
            return;
        };
        let cpref = self.cat_pref(cat);
        for v in list {
            let Some(sid) = num_i64(v.get("series_id")) else {
                continue;
            };
            let name = s(v, "name");
            let pref = if is_cam(name) { 2 } else { cpref };
            let entry = self.series.entry(sid).or_insert_with(|| {
                let t = title_of(name, self.rx.as_ref());
                let bd = match v.get("backdrop_path") {
                    Some(Value::Array(a)) => {
                        a.first().and_then(|x| x.as_str()).unwrap_or("").to_string()
                    }
                    Some(Value::String(s)) => s.clone(),
                    _ => String::new(),
                };
                TrexSeriesRow {
                    series_id: sid,
                    norm: norm(&t),
                    mkey: match_key(&t),
                    year: year_of(&[name, s(v, "releaseDate")]),
                    tmdb: v.get("tmdb").and_then(tmdb_id),
                    genre: s(v, "genre").to_string(),
                    plot: s(v, "plot").to_string(),
                    cover: s(v, "cover").to_string(),
                    backdrop: bd,
                    rating: num_f64(v.get("rating")),
                    last_modified: num_i64(v.get("last_modified")).unwrap_or(0),
                    name: name.to_string(),
                    pref: 0,
                    categories: Vec::new(),
                    title: t,
                }
            });
            entry.pref = entry.pref.max(pref);
            if !entry.categories.contains(&cat.id) {
                entry.categories.push(cat.id.clone());
            }
        }
    }

    pub fn finish(self) -> (TrexCatalogue, usize) {
        let mut movies: Vec<_> = self.movies.into_values().collect();
        movies.sort_by_key(|m| m.stream_id);
        let mut series: Vec<_> = self.series.into_values().collect();
        series.sort_by_key(|s| s.series_id);
        (
            TrexCatalogue {
                categories: self.categories,
                movies,
                series,
            },
            self.failed,
        )
    }
}

/// The nightly job's acceptance rule: never replace a healthy catalogue with an empty or
/// broken one. `prev` is the current `(movies, series)` count.
pub fn sanity_check(
    cat: &TrexCatalogue,
    failed: usize,
    prev: (i64, i64),
    min_movies: u32,
    min_series: u32,
) -> Result<(), String> {
    let (nm, ns) = (cat.movies.len() as i64, cat.series.len() as i64);
    let ncat = cat.categories.len();
    let drop = (prev.0 > 0 && (nm as f64) < prev.0 as f64 * 0.6)
        || (prev.1 > 0 && (ns as f64) < prev.1 as f64 * 0.6);
    if ncat == 0
        || nm + ns == 0
        || failed > ncat / 10
        || nm < min_movies as i64
        || ns < min_series as i64
        || drop
    {
        return Err(format!(
            "trex catalogue rejected: movies={nm} series={ns} categories={ncat} failed={failed} previous={prev:?}"
        ));
    }
    Ok(())
}

/// One row of `get_live_streams`, only the fields the grid uses. The all-channels answer is
/// the provider's biggest (every country, ~15 fields per row): parsed into a generic `Value` it
/// took ~95 MB of heap on the Pi during the full sync. Typed, the other fields are skipped
/// while parsing. Fields stay `Value`s because providers mix numbers and strings.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct LiveStream {
    pub stream_id: Value,
    pub name: Value,
    pub num: Value,
    pub stream_icon: Value,
    pub category_id: Value,
    pub epg_channel_id: Value,
}

/// Live groups (provider order, empty ones dropped) and channels from `get_live_categories`
/// and `get_live_streams`.
pub fn live_from(
    categories: &Value,
    streams: &[LiveStream],
) -> (Vec<(String, String)>, Vec<LiveChannelRow>) {
    let mut channels: Vec<LiveChannelRow> = Vec::new();
    let mut used: HashSet<String> = HashSet::new();
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    for c in streams {
        let Some(sid) = num_i64(Some(&c.stream_id)) else {
            continue;
        };
        let name = c.name.as_str().unwrap_or("");
        if crate::text::is_separator(name) {
            continue; // "##### TR HABER #####" rows are headings, not channels
        }
        let group = id_str(Some(&c.category_id)).unwrap_or_default();
        used.insert(group.clone());
        channels.push(LiveChannelRow {
            stream_id: sid,
            name: name.trim().to_string(),
            num: num_i64(Some(&c.num)).unwrap_or(0),
            icon: text(&c.stream_icon),
            group_id: group,
            epg_id: text(&c.epg_channel_id),
        });
    }
    let groups = categories
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .filter_map(|g| {
            let id = id_str(g.get("category_id"))?;
            used.contains(&id)
                .then(|| (id, s(g, "category_name").trim().to_string()))
        })
        .collect();
    (groups, channels)
}

/// Applies the curated grid (config `live.groups`): only the listed provider categories (by
/// name, case/whitespace-insensitive, or id), in config order, under their labels; channel
/// names lose their country tag, as the old Kodi M3U showed them. Returns the unmatched
/// entries too. An empty list leaves everything as it is.
pub fn curate_live(
    groups: Vec<(String, String)>,
    channels: Vec<LiveChannelRow>,
    wanted: &[crate::config::LiveGroupConfig],
) -> (Vec<(String, String)>, Vec<LiveChannelRow>, Vec<String>) {
    if wanted.is_empty() {
        return (groups, channels, Vec::new());
    }
    let squash = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_uppercase()
    };
    let mut picked: Vec<(String, String)> = Vec::new();
    let mut missing = Vec::new();
    for w in wanted {
        let key = squash(&w.category);
        match groups
            .iter()
            .find(|(id, name)| *id == w.category.trim() || squash(name) == key)
        {
            Some((id, name)) if !picked.iter().any(|(p, _)| p == id) => {
                let label = if w.label.trim().is_empty() {
                    name.clone()
                } else {
                    w.label.trim().to_string()
                };
                picked.push((id.clone(), label));
            }
            Some(_) => {}
            None => missing.push(w.category.clone()),
        }
    }
    let rank: HashMap<&str, usize> = picked
        .iter()
        .enumerate()
        .map(|(i, (id, _))| (id.as_str(), i))
        .collect();
    let mut kept: Vec<(usize, usize, LiveChannelRow)> = channels
        .into_iter()
        .enumerate()
        .filter_map(|(i, mut c)| {
            let r = *rank.get(c.group_id.as_str())?;
            c.name = crate::text::strip_country(&c.name).to_string();
            Some((r, i, c))
        })
        .collect();
    kept.sort_by_key(|(r, i, _)| (*r, *i));
    (
        picked,
        kept.into_iter().map(|(_, _, c)| c).collect(),
        missing,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn builds_with_prefix_cam_and_dedupe() {
        let mut b = CatalogueBuilder::new("EN", &["9".to_string()]);
        let cats = b.wanted(&json!([
            {"category_id": "1", "category_name": "|EN| ACTION"},
            {"category_id": 9, "category_name": "EN - Cinema"},
            {"category_id": "3", "category_name": "|FR| Action"}
        ]));
        assert_eq!(cats.len(), 2);
        assert_eq!(cats[0].name, "Action");
        b.add_movies(&cats[0], Some(&json!([
            {"stream_id": 10, "name": "EN - The Matrix (1999)", "tmdb": "603", "added": "100", "stream_icon": "i", "rating": "8.1", "container_extension": "mkv"},
            {"stream_id": "11", "name": "EN - New Film (2025) HDCAM", "tmdb": 0, "added": 50}
        ])));
        b.add_movies(
            &cats[1],
            Some(&json!([{"stream_id": 10, "name": "EN - The Matrix (1999)"}])),
        );
        let (cat, failed) = b.finish();
        assert_eq!(failed, 0);
        assert_eq!(cat.movies.len(), 2);
        let m = &cat.movies[0];
        assert_eq!(
            (m.title.as_str(), m.year, m.tmdb.as_deref(), m.ext.as_str()),
            ("The Matrix", Some(1999), Some("603"), "mkv")
        );
        assert_eq!(m.pref, 2, "listed in the CAM category");
        assert_eq!(m.categories, vec!["1", "9"]);
        assert_eq!(cat.movies[1].pref, 2);
        assert_eq!(cat.movies[1].tmdb, None);
    }

    #[test]
    fn sanity_rules() {
        let mut b = CatalogueBuilder::new("", &[]);
        let c = WantedCategory {
            id: "1".into(),
            name: "A".into(),
            raw: "A".into(),
        };
        b.add_movies(&c, Some(&json!([{"stream_id": 1, "name": "X"}])));
        let (cat, failed) = b.finish();
        assert!(sanity_check(&cat, failed, (0, 0), 0, 0).is_ok());
        assert!(
            sanity_check(&cat, failed, (100, 0), 0, 0).is_err(),
            "big drop"
        );
        assert!(
            sanity_check(&cat, failed, (0, 0), 5, 0).is_err(),
            "below minimum"
        );
        assert!(
            sanity_check(&TrexCatalogue::default(), 0, (0, 0), 0, 0).is_err(),
            "empty"
        );
    }

    #[test]
    fn curated_live_grid() {
        use crate::config::LiveGroupConfig;
        let (g, c) = live_from(
            &json!([{"category_id": "7", "category_name": "UK| NEWS"}, {"category_id": "1258", "category_name": "TR| TURKIYE"},
                    {"category_id": "1260", "category_name": "TR|  HABER KANALLARI"}]),
            &rows(json!([
                {"stream_id": 1, "name": "##### TURKIYE 4K / HD #####", "category_id": "1258"},
                {"stream_id": 2, "name": "TR| TRT 1 HD", "category_id": "1258"},
                {"stream_id": 3, "name": "TR| TRT HABER HD", "category_id": "1260"},
                {"stream_id": 4, "name": "UK| BBC NEWS", "category_id": "7"},
                {"stream_id": 5, "name": "TR| ATV HD", "category_id": "1258"}
            ])),
        );
        assert_eq!(c.len(), 4, "separator row dropped");
        let wanted = vec![
            LiveGroupConfig {
                category: "tr| haber kanallari".into(),
                label: "Haber".into(),
            },
            LiveGroupConfig {
                category: "1258".into(),
                label: "Türkiye".into(),
            },
            LiveGroupConfig {
                category: "TR| GONE".into(),
                label: String::new(),
            },
        ];
        let (g, c, missing) = curate_live(g, c, &wanted);
        assert_eq!(
            g,
            vec![
                ("1260".to_string(), "Haber".to_string()),
                ("1258".to_string(), "Türkiye".to_string())
            ]
        );
        let names: Vec<_> = c.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["TRT HABER HD", "TRT 1 HD", "ATV HD"],
            "config order, then provider order"
        );
        assert_eq!(missing, vec!["TR| GONE"]);
        let (g2, c2, _) = curate_live(vec![("7".into(), "UK| NEWS".into())], vec![], &[]);
        assert_eq!((g2.len(), c2.len()), (1, 0), "empty list keeps everything");
    }

    #[test]
    fn live_groups_skip_empty() {
        let (g, c) = live_from(
            &json!([{"category_id": "1", "category_name": "Sports"}, {"category_id": "2", "category_name": "Empty"}]),
            &rows(json!([{"stream_id": 5, "name": "Sky Sports F1 HD", "category_id": "1", "num": 3, "stream_icon": "u"}])),
        );
        assert_eq!(g, vec![("1".to_string(), "Sports".to_string())]);
        assert_eq!(c[0].stream_id, 5);
    }

    fn rows(v: Value) -> Vec<LiveStream> {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn live_rows_mixed_types_and_extra_fields() {
        // Providers send ids as numbers or strings and many fields the grid never reads.
        let r = rows(json!([
            {"num": "12", "name": " TR| TRT 1 ", "stream_type": "live", "stream_id": "41",
             "stream_icon": "http://i/x.png", "epg_channel_id": "trt1.tr", "added": "1",
             "category_id": 1258, "custom_sid": null, "tv_archive": 0, "direct_source": "",
             "tv_archive_duration": 0, "thumbnail": ""},
            {"name": "no id"},
            {"stream_id": 42, "name": null, "epg_channel_id": null}
        ]));
        let (g, c) = live_from(&json!([{"category_id": 1258, "category_name": "TR"}]), &r);
        assert_eq!(g, vec![("1258".to_string(), "TR".to_string())]);
        assert_eq!(c.len(), 2, "a row without stream_id is skipped");
        assert_eq!(
            (c[0].stream_id, c[0].num, c[0].name.as_str(), c[0].group_id.as_str()),
            (41, 12, "TR| TRT 1", "1258")
        );
        assert_eq!((c[0].icon.as_str(), c[0].epg_id.as_str()), ("http://i/x.png", "trt1.tr"));
        assert_eq!((c[1].name.as_str(), c[1].epg_id.as_str()), ("", ""));
    }
}
