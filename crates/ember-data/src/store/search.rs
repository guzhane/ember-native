//! Trex search/filter (SPEC §5.3: ≤ 20 ms on the Pi; this aims for ≤ 10 ms).
//!
//! A pure SQL plan cost 19–21 ms on the Pi for broad text + category + year queries: every
//! hit is a B-tree probe, and the total needs all of them. Instead, a compact per-generation
//! filter index is kept in memory (about 1.5 MB for 30k titles): ids in display order, year,
//! best-copy flag, category membership and the normalised titles in one buffer. A query is one
//! linear pass over it (text match by substring scan, filters by array lookups), which gives
//! the page and the exact total together; then the page's 64 rows come from SQLite in one
//! statement. The index is rebuilt when the live catalogue generation changes.

use super::{Result, Store};
use crate::model::{Card, ItemRef, Kind, Page, ProfileId, TrexQuery, TrexSort};
use crate::text::{norm, wall_poster};
use rusqlite::params_from_iter;
use std::collections::HashMap;

/// Index for one kind (movies or series).
pub(crate) struct Table {
    /// Ids in "Added" order: newest first, then highest id.
    ids: Vec<i64>,
    /// Year per entry (0 = unknown).
    years: Vec<i32>,
    /// Best copy of its title.
    canon: Vec<bool>,
    /// Entry indices in "Rating" order (CAM last, best rated, best copy, newest).
    by_rating: Vec<u32>,
    /// `\n` + norm of entry 0 + `\n` + norm of entry 1 …: one buffer to scan.
    text: String,
    /// Byte offset where each entry's norm starts in `text`.
    starts: Vec<u32>,
    /// Category id → entry indices, ascending (= Added order).
    cats: HashMap<String, Vec<u32>>,
}

/// Both kinds, tagged with the catalogue generation they were built from.
pub(crate) struct Index {
    key: (String, String),
    movies: Table,
    series: Table,
}

struct Bits(Vec<u64>);

impl Bits {
    fn new(n: usize) -> Bits {
        Bits(vec![0; n.div_ceil(64)])
    }
    fn set(&mut self, i: usize) {
        self.0[i / 64] |= 1 << (i % 64);
    }
    fn get(&self, i: usize) -> bool {
        self.0[i / 64] & (1 << (i % 64)) != 0
    }
}

impl Table {
    fn load(store: &Store, show: bool) -> Result<Table> {
        let (t, idc, order, mt) = if show {
            (
                "trex_series",
                "series_id",
                "last_modified",
                "trex_series_cat",
            )
        } else {
            ("trex_movies", "stream_id", "added", "trex_movie_cat")
        };
        let sql = store.g(&format!(
            "SELECT {idc}, norm, COALESCE(year, 0), canon, pref, COALESCE(rating, 0) FROM {t} ORDER BY {order} DESC, {idc} DESC"
        ))?;
        let mut st = store.conn.prepare(&sql)?;
        let mut rows = st.query([])?;
        let mut tb = Table {
            ids: Vec::new(),
            years: Vec::new(),
            canon: Vec::new(),
            by_rating: Vec::new(),
            text: String::from("\n"),
            starts: Vec::new(),
            cats: HashMap::new(),
        };
        let mut rank: Vec<(bool, f64, i64)> = Vec::new();
        while let Some(r) = rows.next()? {
            tb.ids.push(r.get(0)?);
            tb.starts.push(tb.text.len() as u32);
            tb.text.push_str(r.get_ref(1)?.as_str().unwrap_or(""));
            tb.text.push('\n');
            tb.years.push(r.get(2)?);
            tb.canon.push(r.get(3)?);
            let pref: i64 = r.get(4)?;
            rank.push((pref >= 2, r.get(5)?, pref));
        }
        let mut by_rating: Vec<u32> = (0..tb.ids.len() as u32).collect();
        // Same order as the SQL it replaces; ties keep Added order (stable sort).
        by_rating.sort_by(|&a, &b| {
            let (x, y) = (&rank[a as usize], &rank[b as usize]);
            x.0.cmp(&y.0).then(y.1.total_cmp(&x.1)).then(x.2.cmp(&y.2))
        });
        tb.by_rating = by_rating;
        let pos: HashMap<i64, u32> = tb
            .ids
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, i as u32))
            .collect();
        let mut st = store
            .conn
            .prepare(&store.g(&format!("SELECT cat_id, {idc} FROM {mt}"))?)?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            if let Some(&p) = pos.get(&r.get::<_, i64>(1)?) {
                tb.cats.entry(r.get(0)?).or_default().push(p);
            }
        }
        for v in tb.cats.values_mut() {
            v.sort_unstable();
            v.dedup();
        }
        Ok(tb)
    }

    /// Entries whose title contains `q` (3+ chars) or has a word starting with `q` (1–2).
    fn text_hits(&self, q: &str) -> Bits {
        let mut bits = Bits::new(self.ids.len());
        let bytes = self.text.as_bytes();
        let word_prefix = q.len() < 3;
        let mut entry = 0usize;
        for (at, _) in self.text.match_indices(q) {
            if word_prefix && !matches!(bytes[at - 1], b' ' | b'\n') {
                continue;
            }
            // Matches come in order: walk forward to the entry holding `at`.
            while entry + 1 < self.starts.len() && self.starts[entry + 1] as usize <= at {
                entry += 1;
            }
            bits.set(entry);
        }
        bits
    }

    /// `(entry indices of the page, total)`.
    fn run(&self, q: &TrexQuery, text: &str) -> (Vec<u32>, u32) {
        let hits = (!text.is_empty()).then(|| self.text_hits(text));
        let cat = q.category.as_deref().filter(|c| !c.is_empty());
        let members: &[u32] = match cat {
            Some(c) => self.cats.get(c).map(Vec::as_slice).unwrap_or(&[]),
            None => &[],
        };
        let in_cat = match (cat, q.sort) {
            (Some(_), TrexSort::Rating) => {
                let mut b = Bits::new(self.ids.len());
                members.iter().for_each(|&i| b.set(i as usize));
                Some(b)
            }
            _ => None,
        };
        let keep = |i: u32| {
            let i = i as usize;
            hits.as_ref().is_none_or(|h| h.get(i))
                && q.year.is_none_or(|y| self.years[i] == y)
                && (cat.is_some() || self.canon[i])
                && in_cat.as_ref().is_none_or(|b| b.get(i))
        };
        let (offset, limit) = (q.offset as usize, q.limit as usize);
        let mut page = Vec::with_capacity(limit.min(256));
        let mut total = 0usize;
        let mut take = |i: u32| {
            if keep(i) {
                if total >= offset && page.len() < limit {
                    page.push(i);
                }
                total += 1;
            }
        };
        match (q.sort, cat) {
            (TrexSort::Added, Some(_)) => members.iter().for_each(|&i| take(i)),
            (TrexSort::Added, None) => (0..self.ids.len() as u32).for_each(&mut take),
            (TrexSort::Rating, _) => self.by_rating.iter().for_each(|&i| take(i)),
        }
        (page, total as u32)
    }
}

impl Store {
    fn search_key(&self) -> Result<(String, String)> {
        Ok((
            self.trex_gen()?,
            self.meta("trex_built")?.unwrap_or_default(),
        ))
    }

    /// Builds the in-memory search index for the live catalogue if it is missing or stale
    /// (~100 ms on the Pi, once per catalogue sync). [`Store::trex_search`] does this on
    /// demand; call it at startup and on [`crate::sync::Change::Trex`] so no keystroke pays it.
    pub fn prepare_search(&self) -> Result<()> {
        let key = self.search_key()?;
        if self
            .search
            .borrow()
            .as_ref()
            .is_some_and(|ix| ix.key == key)
        {
            return Ok(());
        }
        let ix = Index {
            movies: Table::load(self, false)?,
            series: Table::load(self, true)?,
            key,
        };
        *self.search.borrow_mut() = Some(ix);
        Ok(())
    }

    /// Search / filter the Trex catalogue: text (3+ characters: a substring of the normalised
    /// title; 1–2 characters: the start of a title word), category and year, newest first (or
    /// by rating), one copy per title unless a category is chosen (then exactly that
    /// category's entries). Returns one page plus the exact total for virtual scrolling.
    pub fn trex_search(&self, profile: ProfileId, q: &TrexQuery) -> Result<Page<Card>> {
        self.prepare_search()?;
        let show = q.kind == Kind::Show;
        let text = norm(&q.text);
        let (ids, total) = {
            let ix = self.search.borrow();
            let tb = ix
                .as_ref()
                .map(|ix| if show { &ix.series } else { &ix.movies })
                .expect("prepared");
            let (page, total) = tb.run(q, &text);
            (
                page.into_iter()
                    .map(|i| tb.ids[i as usize])
                    .collect::<Vec<i64>>(),
                total,
            )
        };
        let items = self.trex_cards(profile, show, &ids)?;
        Ok(Page {
            total,
            offset: q.offset,
            items,
        })
    }

    /// Cards for `ids` in that order, with `profile`'s watch state, in one statement.
    fn trex_cards(&self, profile: ProfileId, show: bool, ids: &[i64]) -> Result<Vec<Card>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let (t, idc, img, hk, kind) = if show {
            ("trex_series", "series_id", "cover", "none", Kind::Show)
        } else {
            ("trex_movies", "stream_id", "icon", "movie", Kind::Movie)
        };
        let marks = vec!["?"; ids.len()].join(",");
        let p = profile.0; // an integer: safe to inline ahead of the id list
        let sql = self.g(&format!(
            "SELECT x.{idc}, x.title, x.year, x.{img}, w.finished, w.pos, w.total FROM {t} x
             LEFT JOIN watch_history w ON w.profile = {p} AND w.source = 'trex' AND w.kind = '{hk}'
                                          AND w.id = CAST(x.{idc} AS TEXT)
             WHERE x.{idc} IN ({marks})"
        ))?;
        let mut st = self.conn.prepare_cached(&sql)?;
        let mut by_id: HashMap<i64, Card> = HashMap::with_capacity(ids.len());
        let rows = st.query_map(params_from_iter(ids.iter()), |r| {
            let id: i64 = r.get(0)?;
            let image: String = r.get(3)?;
            let watched = r.get::<_, Option<bool>>(4)?.unwrap_or(false);
            let (pos, len): (Option<i64>, Option<i64>) = (r.get(5)?, r.get(6)?);
            let progress = match (watched, pos, len) {
                (false, Some(p), Some(l)) if l > 0 && p > 0 => {
                    (p as f64 / l as f64).clamp(0.0, 1.0) as f32
                }
                _ => 0.0,
            };
            Ok(Card {
                item: ItemRef::trex(kind, id.to_string()),
                title: r.get(1)?,
                sub: String::new(),
                year: r.get(2)?,
                image: wall_poster(&image),
                progress,
                watched,
                episode: None,
            })
        })?;
        for c in rows {
            let c = c?;
            by_id.insert(c.item.id.parse().unwrap_or(0), c);
        }
        Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
    }
}
