//! Shared test helpers: a synthetic Trex catalogue shaped like the real one.
#![allow(dead_code)]

use ember_data::store::write::{TrexCatalogue, TrexMovieRow, TrexSeriesRow};
use ember_data::text::{match_key, norm};

const WORDS: &[&str] = &[
    "the", "dark", "night", "love", "man", "last", "war", "city", "house", "star", "black", "king",
    "girl", "secret", "lost", "blood", "dead", "world", "story", "time", "fire", "river", "shadow",
    "ghost", "queen", "summer", "winter", "red", "blue", "road", "home", "life", "dream", "storm",
    "wild", "heart", "game", "zero", "silent", "golden", "iron", "empire", "legend", "hunter",
    "island", "mountain", "ocean", "hidden", "broken", "frozen",
];

/// Small deterministic PRNG (xorshift) so runs are comparable.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.max(1))
    }
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn title(rng: &mut Rng, i: usize) -> String {
    let n = 1 + rng.below(4) as usize;
    let mut words: Vec<String> = (0..n)
        .map(|_| WORDS[rng.below(WORDS.len() as u64) as usize].to_string())
        .collect();
    // A distinct tail so most titles are unique, like a real catalogue.
    words.push(base36(i as u64));
    let mut t = words.join(" ");
    if let Some(c) = t.get_mut(0..1) {
        c.make_ascii_uppercase();
    }
    t
}

fn base36(mut n: u64) -> String {
    let digits = b"abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(digits[(n % 26) as usize]);
        n /= 26;
        if n == 0 {
            break;
        }
    }
    String::from_utf8(out).unwrap()
}

/// `movies` movies and `series` series over ~100 categories; about 15 % of titles have a
/// second copy (4K or CAM) sharing their TMDb id, and each title sits in 1–3 categories.
pub fn catalogue(movies: usize, series: usize) -> TrexCatalogue {
    let mut rng = Rng::new(0x5eed);
    let mut cat = TrexCatalogue::default();
    for i in 0..80 {
        cat.categories.push((
            "movie".into(),
            format!("m{i}"),
            format!("Movie Cat {i}"),
            format!("|EN| MOVIE CAT {i}"),
        ));
    }
    for i in 0..30 {
        cat.categories.push((
            "show".into(),
            format!("s{i}"),
            format!("Show Cat {i}"),
            format!("|EN| SHOW CAT {i}"),
        ));
    }
    let mut id = 1_000_000i64;
    let mut i = 0usize;
    while cat.movies.len() < movies {
        let t = title(&mut rng, i);
        let year = 1960 + rng.below(66) as i32;
        let tmdb = (rng.below(10) > 1).then(|| format!("{}", 10_000 + i));
        let copies = if rng.below(100) < 15 { 2 } else { 1 };
        for c in 0..copies {
            if cat.movies.len() >= movies {
                break;
            }
            id += 1;
            let ncat = 1 + rng.below(3);
            let cats = (0..ncat)
                .map(|_| format!("m{}", rng.below(80)))
                .collect::<Vec<_>>();
            cat.movies.push(TrexMovieRow {
                stream_id: id,
                norm: norm(&t),
                mkey: match_key(&t),
                year: Some(year),
                tmdb: tmdb.clone(),
                rating: Some((rng.below(100) as f64) / 10.0),
                icon: format!("https://image.tmdb.org/t/p/w600_and_h900_bestv2/m{id}.jpg"),
                added: 1_600_000_000 + rng.below(150_000_000) as i64,
                ext: "mkv".into(),
                name: format!("EN - {t} ({year})"),
                pref: if c == 1 { 1 + rng.below(2) as i64 } else { 0 },
                categories: cats,
                title: t.clone(),
            });
        }
        i += 1;
    }
    let mut sid = 0i64;
    while cat.series.len() < series {
        let t = title(&mut rng, i);
        i += 1;
        sid += 1;
        let year = 1990 + rng.below(36) as i32;
        let ncat = 1 + rng.below(2);
        cat.series.push(TrexSeriesRow {
            series_id: sid,
            norm: norm(&t),
            mkey: match_key(&t),
            year: Some(year),
            tmdb: Some(format!("{}", 500_000 + sid)),
            genre: "Drama / Crime".into(),
            plot: "A plot.".into(),
            cover: format!("https://image.tmdb.org/t/p/w600_and_h900_bestv2/s{sid}.jpg"),
            backdrop: String::new(),
            rating: Some((rng.below(100) as f64) / 10.0),
            last_modified: 1_600_000_000 + rng.below(150_000_000) as i64,
            name: format!("EN - {t} ({year})"),
            pref: 0,
            categories: (0..ncat).map(|_| format!("s{}", rng.below(30))).collect(),
            title: t,
        });
    }
    cat
}
