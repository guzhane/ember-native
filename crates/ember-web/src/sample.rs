//! Built-in `--sample` data with parity to `ember-app/src/sample.rs`, enabling full
//! API and LG webOS UI testing without real Jellyfin or Xtream credentials.

use std::collections::HashSet;

use crate::art::ArtRegistry;
use crate::dto::*;
use ember_data::model::Programme;

/// Mutable overlay for interactive sample mode (My List toggles, watched marks).
#[derive(Default)]
pub struct SampleState {
    pub my_list: HashSet<(String, String, String)>,
    pub watched: HashSet<(String, String, String)>,
    pub unwatched: HashSet<(String, String, String)>,
}

impl SampleState {
    pub fn new() -> Self {
        let mut s = Self::default();
        for id in ["tx0", "tx1", "tx2", "tx3", "tx4", "tx5"] {
            s.my_list
                .insert(("trex".into(), "movie".into(), id.into()));
        }
        s.watched.insert(("trex".into(), "movie".into(), "tx3".into()));
        s.watched.insert(("trex".into(), "movie".into(), "tx7".into()));
        s
    }

    pub fn is_in_my_list(&self, source: &str, kind: &str, id: &str) -> bool {
        self.my_list
            .contains(&(source.to_string(), kind.to_string(), id.to_string()))
    }

    pub fn toggle_my_list(&mut self, source: &str, kind: &str, id: &str) -> bool {
        let key = (source.to_string(), kind.to_string(), id.to_string());
        if self.my_list.contains(&key) {
            self.my_list.remove(&key);
            false
        } else {
            self.my_list.insert(key);
            true
        }
    }

    pub fn set_watched(&mut self, source: &str, kind: &str, id: &str, w: bool) {
        let key = (source.to_string(), kind.to_string(), id.to_string());
        if w {
            self.unwatched.remove(&key);
            self.watched.insert(key);
        } else {
            self.watched.remove(&key);
            self.unwatched.insert(key);
        }
    }

    pub fn is_watched(&self, source: &str, kind: &str, id: &str, default: bool) -> bool {
        let key = (source.to_string(), kind.to_string(), id.to_string());
        if self.watched.contains(&key) {
            true
        } else if self.unwatched.contains(&key) {
            false
        } else {
            default
        }
    }
}

fn p(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        String::new()
    } else {
        format!("{}/{name}", dir.trim_end_matches('/'))
    }
}

struct SampleEntry {
    source: &'static str,
    kind: &'static str,
    id: &'static str,
    title: &'static str,
    year: i32,
    runtime_mins: i64,
    genres: &'static str,
    imdb: &'static str,
    rt: &'static str,
    aud: &'static str,
    fileinfo: &'static str,
    plot: &'static str,
    poster: &'static str,
    backdrop: &'static str,
    logo: &'static str,
    category: &'static str,
}

const JF_MOVIES: &[SampleEntry] = &[
    SampleEntry {
        source: "jf",
        kind: "movie",
        id: "jf-saltburn",
        title: "Saltburn",
        year: 2023,
        runtime_mins: 131,
        genres: "Drama, Thriller",
        imdb: "7.0",
        rt: "71%",
        aud: "78%",
        fileinfo: "4K HDR · Dolby Atmos 5.1",
        plot: "Struggling to find his place at Oxford, Oliver Quick is drawn into the world of the charming, aristocratic Felix Catton, who invites him to Saltburn, his eccentric family's sprawling estate, for a summer never to be forgotten.",
        poster: "jf0.jpg",
        backdrop: "sp_saltburn_bg.jpg",
        logo: "sp_saltburn_logo.png",
        category: "drama",
    },
    SampleEntry {
        source: "jf",
        kind: "movie",
        id: "jf-vertigo",
        title: "Vertigo",
        year: 1958,
        runtime_mins: 128,
        genres: "Mystery, Thriller",
        imdb: "8.2",
        rt: "93%",
        aud: "93%",
        fileinfo: "1080p · AC3 5.1",
        plot: "A retired San Francisco detective suffering from acrophobia investigates the strange activities of an old friend's wife, all the while becoming dangerously obsessed with her.",
        poster: "jf4.jpg",
        backdrop: "sp_vertigo_bg.jpg",
        logo: "sp_vertigo_logo.png",
        category: "thriller",
    },
    SampleEntry {
        source: "jf",
        kind: "movie",
        id: "jf-coyote",
        title: "Coyote vs. Acme",
        year: 2026,
        runtime_mins: 103,
        genres: "Comedy, Family",
        imdb: "7.4",
        rt: "88%",
        aud: "91%",
        fileinfo: "1080p · Dolby Digital+ 5.1",
        plot: "After Acme products fail him one too many times in his pursuit of the Roadrunner, Wile E. Coyote hires a billboard lawyer to sue the Acme Corporation.",
        poster: "jf8.jpg",
        backdrop: "sp_coyote_bg.jpg",
        logo: "sp_coyote_logo.png",
        category: "comedy",
    },
    SampleEntry {
        source: "jf",
        kind: "movie",
        id: "jf-tokyo",
        title: "Tokyo Story",
        year: 1953,
        runtime_mins: 136,
        genres: "Drama",
        imdb: "8.1",
        rt: "100%",
        aud: "93%",
        fileinfo: "1080p · FLAC 2.0",
        plot: "An old couple visit their children and grandchildren in the city, but receive little attention.",
        poster: "jf0.jpg",
        backdrop: "cont0.jpg",
        logo: "",
        category: "drama",
    },
    SampleEntry {
        source: "jf",
        kind: "movie",
        id: "jf-rules",
        title: "The Rules of the Game",
        year: 1939,
        runtime_mins: 110,
        genres: "Comedy, Drama",
        imdb: "7.9",
        rt: "97%",
        aud: "89%",
        fileinfo: "1080p · PCM 1.0",
        plot: "A bourgeois life in France at the onset of World War II, as the rich and their poor servants meet up at a French chateau.",
        poster: "jf1.jpg",
        backdrop: "cont1.jpg",
        logo: "",
        category: "drama",
    },
    SampleEntry {
        source: "jf",
        kind: "movie",
        id: "jf-8half",
        title: "8½",
        year: 1963,
        runtime_mins: 138,
        genres: "Drama",
        imdb: "8.0",
        rt: "97%",
        aud: "92%",
        fileinfo: "1080p · PCM 1.0",
        plot: "A harried movie director retreats into his memories and fantasies.",
        poster: "jf2.jpg",
        backdrop: "cont2.jpg",
        logo: "",
        category: "drama",
    },
    SampleEntry {
        source: "jf",
        kind: "movie",
        id: "jf-kane",
        title: "Citizen Kane",
        year: 1941,
        runtime_mins: 119,
        genres: "Drama, Mystery",
        imdb: "8.3",
        rt: "99%",
        aud: "90%",
        fileinfo: "4K HDR · DTS-HD MA 1.0",
        plot: "Following the death of publishing tycoon Charles Foster Kane, reporters scramble to uncover the meaning of his final utterance: Rosebud.",
        poster: "jf3.jpg",
        backdrop: "cont3.jpg",
        logo: "",
        category: "drama",
    },
    SampleEntry {
        source: "jf",
        kind: "movie",
        id: "jf-babadook",
        title: "The Babadook",
        year: 2014,
        runtime_mins: 94,
        genres: "Horror, Drama",
        imdb: "6.8",
        rt: "98%",
        aud: "72%",
        fileinfo: "1080p · DTS-HD MA 5.1",
        plot: "A single mother and her child fall into a deep well of paranoia when an eerie children's book titled Mister Babadook manifests in their home.",
        poster: "jf9.jpg",
        backdrop: "cont2.jpg",
        logo: "",
        category: "thriller",
    },
    SampleEntry {
        source: "jf",
        kind: "movie",
        id: "jf-moana",
        title: "Moana",
        year: 2016,
        runtime_mins: 107,
        genres: "Animation, Family",
        imdb: "7.6",
        rt: "95%",
        aud: "89%",
        fileinfo: "4K HDR · Dolby Atmos 7.1",
        plot: "In ancient Polynesia, when a terrible curse incurred by the demigod Maui reaches Moana's island, she answers the Ocean's call to seek out Maui to set things right.",
        poster: "jf11.jpg",
        backdrop: "cont0.jpg",
        logo: "",
        category: "comedy",
    },
];

const JF_SHOWS: &[SampleEntry] = &[SampleEntry {
    source: "jf",
    kind: "show",
    id: "jf-widows-bay",
    title: "Widow's Bay",
    year: 2026,
    runtime_mins: 52,
    genres: "Drama, Mystery",
    imdb: "7.9",
    rt: "94%",
    aud: "88%",
    fileinfo: "1080p · Dolby Digital 5.1",
    plot: "The mayor of a New England town resolves to turn it into the next tourist hot spot, despite local warnings that it's cursed.",
    poster: "jf5.jpg",
    backdrop: "show_bg.jpg",
    logo: "show_logo.png",
    category: "drama",
}];

const TREX_MOVIES: &[SampleEntry] = &[
    SampleEntry {
        source: "trex",
        kind: "movie",
        id: "tx-nobody2",
        title: "Nobody 2",
        year: 2025,
        runtime_mins: 89,
        genres: "Action, Thriller",
        imdb: "6.6",
        rt: "78%",
        aud: "84%",
        fileinfo: "1080p · AAC 5.1",
        plot: "Former assassin Hutch Mansell takes his family on a nostalgic vacation to a small-town theme park, only to be pulled back into violence by a corrupt operator, a crooked sheriff and a ruthless crime boss.",
        poster: "tx0.jpg",
        backdrop: "sp_nobody2_bg.jpg",
        logo: "sp_nobody2_logo.png",
        category: "action",
    },
    SampleEntry {
        source: "trex",
        kind: "movie",
        id: "tx0",
        title: "Verity",
        year: 2026,
        runtime_mins: 118,
        genres: "Thriller, Drama",
        imdb: "7.1",
        rt: "80%",
        aud: "85%",
        fileinfo: "1080p · AAC 5.1",
        plot: "A struggling writer accepts the offer of a lifetime to finish the remaining books of a famous author's bestselling series.",
        poster: "tx0.jpg",
        backdrop: "cont0.jpg",
        logo: "",
        category: "thriller",
    },
    SampleEntry {
        source: "trex",
        kind: "movie",
        id: "tx1",
        title: "The Odyssey",
        year: 2026,
        runtime_mins: 162,
        genres: "Action, Adventure",
        imdb: "8.4",
        rt: "92%",
        aud: "94%",
        fileinfo: "4K · EAC3 5.1",
        plot: "Odysseus undertakes a perilous decade-long voyage home to Ithaca after the fall of Troy.",
        poster: "tx1.jpg",
        backdrop: "cont1.jpg",
        logo: "",
        category: "action",
    },
    SampleEntry {
        source: "trex",
        kind: "movie",
        id: "tx2",
        title: "Primetime",
        year: 2025,
        runtime_mins: 104,
        genres: "Drama, Thriller",
        imdb: "6.9",
        rt: "75%",
        aud: "79%",
        fileinfo: "1080p · AAC 2.0",
        plot: "An investigative journalist uncovers a conspiracy hidden in plain sight on live television.",
        poster: "tx2.jpg",
        backdrop: "cont2.jpg",
        logo: "",
        category: "thriller",
    },
    SampleEntry {
        source: "trex",
        kind: "movie",
        id: "tx3",
        title: "Resident Evil",
        year: 2026,
        runtime_mins: 112,
        genres: "Action, Horror",
        imdb: "6.7",
        rt: "70%",
        aud: "81%",
        fileinfo: "1080p · EAC3 5.1",
        plot: "Survivors fight to escape a quarantined research facility after a bio-containment breach.",
        poster: "tx3.jpg",
        backdrop: "cont3.jpg",
        logo: "",
        category: "action",
    },
    SampleEntry {
        source: "trex",
        kind: "movie",
        id: "tx4",
        title: "Fall 2: Deadpoint",
        year: 2026,
        runtime_mins: 98,
        genres: "Thriller",
        imdb: "6.5",
        rt: "72%",
        aud: "76%",
        fileinfo: "1080p · AAC 5.1",
        plot: "Two climbers face a desperate fight for survival thousands of feet above the desert floor.",
        poster: "tx4.jpg",
        backdrop: "cont0.jpg",
        logo: "",
        category: "thriller",
    },
    SampleEntry {
        source: "trex",
        kind: "movie",
        id: "tx5",
        title: "By Any Means",
        year: 2025,
        runtime_mins: 115,
        genres: "Crime, Thriller",
        imdb: "7.3",
        rt: "84%",
        aud: "86%",
        fileinfo: "1080p · EAC3 5.1",
        plot: "A hitman and a federal agent form an unlikely alliance in 1960s Mississippi.",
        poster: "tx5.jpg",
        backdrop: "cont1.jpg",
        logo: "",
        category: "thriller",
    },
    SampleEntry {
        source: "trex",
        kind: "movie",
        id: "tx7",
        title: "Spider-Man: Brand New Day",
        year: 2026,
        runtime_mins: 141,
        genres: "Action, Sci-Fi",
        imdb: "8.0",
        rt: "91%",
        aud: "95%",
        fileinfo: "4K · EAC3 5.1",
        plot: "Peter Parker begins a new chapter in New York City when an unexpected threat emerges.",
        poster: "tx7.jpg",
        backdrop: "cont3.jpg",
        logo: "",
        category: "action",
    },
];

const TREX_SHOWS: &[SampleEntry] = &[
    SampleEntry {
        source: "trex",
        kind: "show",
        id: "tx-show-1",
        title: "Heartland",
        year: 2024,
        runtime_mins: 45,
        genres: "Drama",
        imdb: "8.5",
        rt: "89%",
        aud: "92%",
        fileinfo: "1080p · AAC 2.0",
        plot: "A multi-generational saga set in Alberta, Canada, centering on a family getting through life together in both happy and trying times.",
        poster: "tx23.jpg",
        backdrop: "ep0.jpg",
        logo: "",
        category: "drama",
    },
    SampleEntry {
        source: "trex",
        kind: "show",
        id: "tx-show-2",
        title: "Our History",
        year: 2025,
        runtime_mins: 50,
        genres: "Drama, Mystery",
        imdb: "7.8",
        rt: "86%",
        aud: "84%",
        fileinfo: "1080p · AAC 5.1",
        plot: "Decades-old secrets resurface when a historian investigates a coastal town's founding.",
        poster: "tx26.jpg",
        backdrop: "ep1.jpg",
        logo: "",
        category: "drama",
    },
];

fn all_entries() -> impl Iterator<Item = &'static SampleEntry> {
    JF_MOVIES
        .iter()
        .chain(JF_SHOWS.iter())
        .chain(TREX_MOVIES.iter())
        .chain(TREX_SHOWS.iter())
}

fn find_entry(source: &str, kind: &str, id: &str) -> Option<&'static SampleEntry> {
    all_entries().find(|e| e.source == source && e.kind == kind && e.id == id)
}

fn fmt_meta(e: &SampleEntry) -> String {
    if e.kind == "show" {
        format!("{} · 1 season · {}", e.year, e.genres)
    } else {
        let h = e.runtime_mins / 60;
        let m = e.runtime_mins % 60;
        let dur = if h > 0 && m > 0 {
            format!("{h}h {m}m")
        } else if h > 0 {
            format!("{h}h")
        } else {
            format!("{m}m")
        };
        format!("{} · {} · {}", e.year, dur, e.genres)
    }
}

pub fn home(dir: &str, sample: &SampleState, art: &mut ArtRegistry) -> HomeDto {
    let spot_ids = [
        ("jf", "movie", "jf-saltburn"),
        ("trex", "movie", "tx-nobody2"),
        ("jf", "show", "jf-widows-bay"),
        ("jf", "movie", "jf-vertigo"),
        ("jf", "movie", "jf-coyote"),
    ];
    let spotlight = spot_ids
        .iter()
        .filter_map(|(s, k, id)| find_entry(s, k, id))
        .map(|e| SpotDto {
            item: ItemRefDto {
                source: e.source.into(),
                kind: e.kind.into(),
                id: e.id.into(),
            },
            title: e.title.into(),
            meta: fmt_meta(e),
            ratings: RatingsDto {
                imdb: e.imdb.into(),
                rt: e.rt.into(),
                aud: e.aud.into(),
            },
            fileinfo: e.fileinfo.into(),
            plot: e.plot.into(),
            backdrop: art.register(&p(dir, e.backdrop)),
            logo: if e.logo.is_empty() {
                String::new()
            } else {
                art.register(&p(dir, e.logo))
            },
            source: e.source.into(),
        })
        .collect();

    let cont = vec![
        CardDto {
            item: ItemRefDto {
                source: "jf".into(),
                kind: "movie".into(),
                id: "jf-saltburn".into(),
            },
            title: "Saltburn".into(),
            sub: "1h 27m left".into(),
            year: Some(2023),
            image: art.register(&p(dir, "cont0.jpg")),
            progress: 0.24,
            watched: false,
            episode: None,
            rank: None,
        },
        CardDto {
            item: ItemRefDto {
                source: "jf".into(),
                kind: "movie".into(),
                id: "jf-vertigo".into(),
            },
            title: "Vertigo".into(),
            sub: "1h 3m left".into(),
            year: Some(1958),
            image: art.register(&p(dir, "cont1.jpg")),
            progress: 0.44,
            watched: false,
            episode: None,
            rank: None,
        },
        CardDto {
            item: ItemRefDto {
                source: "jf".into(),
                kind: "episode".into(),
                id: "jf-wb-s1e2".into(),
            },
            title: "Widow's Bay".into(),
            sub: "S1 · E2".into(),
            year: Some(2026),
            image: art.register(&p(dir, "ep2.jpg")),
            progress: 0.40,
            watched: false,
            episode: Some((1, 2)),
            rank: None,
        },
    ];

    let trending: Vec<CardDto> = TREX_MOVIES
        .iter()
        .enumerate()
        .map(|(i, e)| CardDto {
            item: ItemRefDto {
                source: e.source.into(),
                kind: e.kind.into(),
                id: e.id.into(),
            },
            title: e.title.into(),
            sub: String::new(),
            year: Some(e.year),
            image: art.register(&p(dir, e.poster)),
            progress: 0.0,
            watched: sample.is_watched(e.source, e.kind, e.id, false),
            episode: None,
            rank: Some(i as u32 + 1),
        })
        .collect();

    let my_list_items: Vec<CardDto> = all_entries()
        .filter(|e| sample.is_in_my_list(e.source, e.kind, e.id))
        .map(|e| CardDto {
            item: ItemRefDto {
                source: e.source.into(),
                kind: e.kind.into(),
                id: e.id.into(),
            },
            title: e.title.into(),
            sub: String::new(),
            year: Some(e.year),
            image: art.register(&p(dir, e.poster)),
            progress: 0.0,
            watched: sample.is_watched(e.source, e.kind, e.id, false),
            episode: None,
            rank: None,
        })
        .collect();

    let mut rows = Vec::new();
    if !my_list_items.is_empty() {
        rows.push(RowDto {
            id: "my_list".into(),
            title: "My List".into(),
            kind: "poster",
            items: my_list_items,
        });
    }
    rows.push(RowDto {
        id: "continue".into(),
        title: "Continue watching".into(),
        kind: "landscape",
        items: cont,
    });
    rows.push(RowDto {
        id: "trex_movie_trend".into(),
        title: "Trending movies".into(),
        kind: "poster",
        items: trending,
    });

    HomeDto { spotlight, rows }
}

pub fn jellyfin_wall(
    dir: &str,
    sample: &SampleState,
    art: &mut ArtRegistry,
    kind: &str,
    sort: &str,
    offset: usize,
    limit: usize,
) -> JellyfinWallDto {
    let mut list: Vec<&SampleEntry> = if kind == "show" {
        JF_SHOWS.iter().collect()
    } else {
        JF_MOVIES.iter().collect()
    };
    match sort {
        "title" => list.sort_by(|a, b| a.title.cmp(b.title)),
        "year" => list.sort_by(|a, b| b.year.cmp(&a.year).then(a.title.cmp(b.title))),
        _ => {}
    }
    let total = list.len();
    let items = list
        .into_iter()
        .enumerate()
        .skip(offset)
        .take(limit)
        .map(|(i, e)| {
            let watched = sample.is_watched(e.source, e.kind, e.id, false);
            let tag = if sort == "date_added" && i < 8 && !watched {
                "new".into()
            } else {
                String::new()
            };
            PosterDto {
                item: ItemRefDto {
                    source: e.source.into(),
                    kind: e.kind.into(),
                    id: e.id.into(),
                },
                title: e.title.into(),
                year: Some(e.year),
                image: art.register(&p(dir, e.poster)),
                watched,
                tag,
                rank: None,
            }
        })
        .collect();
    JellyfinWallDto {
        total,
        offset,
        sort: sort.to_string(),
        items,
    }
}

pub fn trex_browse(
    dir: &str,
    sample: &SampleState,
    art: &mut ArtRegistry,
    kind: &str,
) -> TrexBrowseDto {
    let list = if kind == "show" {
        TREX_SHOWS
    } else {
        TREX_MOVIES
    };
    let new = list
        .iter()
        .map(|e| PosterDto {
            item: ItemRefDto {
                source: e.source.into(),
                kind: e.kind.into(),
                id: e.id.into(),
            },
            title: e.title.into(),
            year: Some(e.year),
            image: art.register(&p(dir, e.poster)),
            watched: sample.is_watched(e.source, e.kind, e.id, false),
            tag: String::new(),
            rank: None,
        })
        .collect();
    let trending = list
        .iter()
        .enumerate()
        .map(|(i, e)| PosterDto {
            item: ItemRefDto {
                source: e.source.into(),
                kind: e.kind.into(),
                id: e.id.into(),
            },
            title: e.title.into(),
            year: Some(e.year),
            image: art.register(&p(dir, e.poster)),
            watched: sample.is_watched(e.source, e.kind, e.id, false),
            tag: String::new(),
            rank: Some(i as u32 + 1),
        })
        .collect();
    let categories = vec![
        CategoryDto {
            id: "action".into(),
            name: "Action".into(),
        },
        CategoryDto {
            id: "drama".into(),
            name: "Drama".into(),
        },
        CategoryDto {
            id: "thriller".into(),
            name: "Thriller".into(),
        },
    ];
    let mut years: Vec<i32> = list.iter().map(|e| e.year).collect();
    years.sort_by(|a, b| b.cmp(a));
    years.dedup();
    TrexBrowseDto {
        new,
        trending,
        categories,
        years,
    }
}

pub fn trex_search(
    dir: &str,
    sample: &SampleState,
    art: &mut ArtRegistry,
    q: &ember_data::model::TrexQuery,
) -> TrexSearchDto {
    let list = if q.kind == ember_data::model::Kind::Show {
        TREX_SHOWS
    } else {
        TREX_MOVIES
    };
    let needle = q.text.trim().to_ascii_lowercase();
    let mut matched: Vec<&SampleEntry> = list
        .iter()
        .filter(|e| {
            (needle.is_empty() || e.title.to_ascii_lowercase().contains(&needle))
                && q.category
                    .as_deref()
                    .is_none_or(|c| c.is_empty() || e.category == c)
                && q.year.is_none_or(|y| e.year == y)
        })
        .collect();
    if q.sort == ember_data::model::TrexSort::Rating {
        matched.sort_by(|a, b| {
            let ra = a.imdb.parse::<f32>().unwrap_or(0.0);
            let rb = b.imdb.parse::<f32>().unwrap_or(0.0);
            rb.total_cmp(&ra)
        });
    }
    let total = matched.len() as u32;
    let items = matched
        .into_iter()
        .skip(q.offset as usize)
        .take(q.limit as usize)
        .map(|e| PosterDto {
            item: ItemRefDto {
                source: e.source.into(),
                kind: e.kind.into(),
                id: e.id.into(),
            },
            title: e.title.into(),
            year: Some(e.year),
            image: art.register(&p(dir, e.poster)),
            watched: sample.is_watched(e.source, e.kind, e.id, false),
            tag: String::new(),
            rank: None,
        })
        .collect();
    TrexSearchDto {
        total,
        offset: q.offset,
        items,
    }
}

pub fn episodes(
    dir: &str,
    sample: &SampleState,
    art: &mut ArtRegistry,
    source: &str,
    id: &str,
    season: i32,
) -> EpisodesDto {
    if season != 1 {
        return EpisodesDto {
            season,
            episodes: Vec::new(),
        };
    }
    let prefix = if source == "jf" && id == "jf-widows-bay" {
        "jf-wb"
    } else {
        id
    };
    let eps = [
        (1, "Arrival", "The mayor welcomes the first wave of visitors to Widow's Bay.", "ep0.jpg", true, 0),
        (2, "Low Tide", "Strange lights appear beyond the breakwater as storms roll in.", "ep1.jpg", false, 1240),
        (3, "Harbor Bell", "A century-old diary hints at why the lighthouse was sealed.", "ep2.jpg", false, 0),
    ];
    let list = eps
        .iter()
        .map(|(num, title, plot, thumb, def_w, resume)| {
            let ep_id = format!("{prefix}-s1e{num}");
            let watched = sample.is_watched(source, "episode", &ep_id, *def_w);
            let duration = 3120i64;
            let resume_secs = if watched { 0 } else { *resume };
            let progress = if resume_secs > 0 {
                (resume_secs as f32 / duration as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            EpisodeDto {
                item: ItemRefDto {
                    source: source.into(),
                    kind: "episode".into(),
                    id: ep_id,
                },
                season: 1,
                episode: *num,
                title: (*title).into(),
                plot: (*plot).into(),
                thumb: art.register(&p(dir, thumb)),
                duration_secs: duration,
                watched,
                resume_secs,
                progress,
                fileinfo: "1080p · Dolby Digital 5.1".into(),
            }
        })
        .collect();
    EpisodesDto {
        season,
        episodes: list,
    }
}

pub fn details(
    dir: &str,
    sample: &SampleState,
    art: &mut ArtRegistry,
    source: &str,
    kind: &str,
    id: &str,
) -> Option<DetailsDto> {
    let e = find_entry(source, kind, id)?;
    let is_show = e.kind == "show";
    let seasons = if is_show { vec![1] } else { Vec::new() };
    let eps = if is_show {
        episodes(dir, sample, art, source, id, 1).episodes
    } else {
        Vec::new()
    };
    let (play_label, play, resume_secs, progress) = if is_show {
        if let Some(ep) = eps.iter().find(|ep| !ep.watched) {
            let verb = if ep.resume_secs > 0 { "Resume" } else { "Play" };
            (
                format!("{verb} S{} · E{}", ep.season, ep.episode),
                Some(ep.item.clone()),
                ep.resume_secs,
                ep.progress,
            )
        } else {
            ("Play".into(), eps.first().map(|ep| ep.item.clone()), 0, 0.0)
        }
    } else {
        (
            "Play".into(),
            Some(ItemRefDto {
                source: e.source.into(),
                kind: e.kind.into(),
                id: e.id.into(),
            }),
            0,
            0.0,
        )
    };
    Some(DetailsDto {
        item: ItemRefDto {
            source: e.source.into(),
            kind: e.kind.into(),
            id: e.id.into(),
        },
        title: e.title.into(),
        year: Some(e.year),
        runtime_mins: if is_show { 0 } else { e.runtime_mins },
        genres: e.genres.into(),
        meta: fmt_meta(e),
        ratings: RatingsDto {
            imdb: e.imdb.into(),
            rt: e.rt.into(),
            aud: e.aud.into(),
        },
        fileinfo: e.fileinfo.into(),
        plot: e.plot.into(),
        poster: art.register(&p(dir, e.poster)),
        backdrop: art.register(&p(dir, e.backdrop)),
        logo: if e.logo.is_empty() {
            String::new()
        } else {
            art.register(&p(dir, e.logo))
        },
        watched: sample.is_watched(e.source, e.kind, e.id, false),
        resume_secs,
        progress,
        in_my_list: sample.is_in_my_list(e.source, e.kind, e.id),
        play_label,
        play,
        seasons,
        episodes: eps,
        cast: vec![
            CastDto {
                name: "Barry Keoghan".into(),
                role: "Oliver Quick".into(),
                image: String::new(),
            },
            CastDto {
                name: "Jacob Elordi".into(),
                role: "Felix Catton".into(),
                image: String::new(),
            },
        ],
        stale: false,
    })
}

fn sample_channels() -> Vec<(i64, &'static str, i64, &'static str, &'static str, &'static str)> {
    vec![
        (101, "BBC One HD", 1, "news", "Evening News", "Weather & Regional"),
        (102, "Sky Sports F1", 2, "sports", "Grand Prix Qualifying", "Paddock Live"),
        (103, "TRT 1 HD", 3, "general", "Ana Haber", "Teşkilat"),
        (104, "Euronews", 4, "news", "World Headlines", "Business Line"),
    ]
}

fn make_channel(
    c: (i64, &str, i64, &str, &str, &str),
    now_ts: i64,
) -> ChannelDto {
    let slot_start = now_ts - (now_ts % 3600);
    let p_now = Programme {
        title: c.4.into(),
        start: slot_start,
        stop: slot_start + 3600,
        description: String::new(),
    };
    let p_next = Programme {
        title: c.5.into(),
        start: slot_start + 3600,
        stop: slot_start + 7200,
        description: String::new(),
    };
    ChannelDto {
        stream_id: c.0,
        name: c.1.into(),
        num: c.2,
        icon: String::new(),
        group_id: c.3.into(),
        now: Some(ProgrammeDto::from_model(&p_now, now_ts)),
        next: Some(ProgrammeDto::from_model(&p_next, now_ts)),
    }
}

pub fn live() -> LiveDto {
    let now_ts = ember_data::store::now();
    let chs = sample_channels();
    let favourites = chs.iter().take(3).map(|&c| make_channel(c, now_ts)).collect();
    let groups = vec![
        LiveGroupDto {
            id: "news".into(),
            name: "News".into(),
            count: 2,
            logos: Vec::new(),
        },
        LiveGroupDto {
            id: "sports".into(),
            name: "Sports".into(),
            count: 1,
            logos: Vec::new(),
        },
        LiveGroupDto {
            id: "general".into(),
            name: "General".into(),
            count: 1,
            logos: Vec::new(),
        },
    ];
    LiveDto {
        favourites,
        groups,
        epg_synced: Some(now_ts),
    }
}

pub fn live_group(id: &str) -> Option<LiveGroupDetailDto> {
    let now_ts = ember_data::store::now();
    let name = match id {
        "news" => "News",
        "sports" => "Sports",
        "general" => "General",
        _ => return None,
    };
    let channels = sample_channels()
        .into_iter()
        .filter(|c| c.3 == id)
        .map(|c| make_channel(c, now_ts))
        .collect();
    Some(LiveGroupDetailDto {
        id: id.into(),
        name: name.into(),
        channels,
    })
}

pub fn play(source: &str, kind: &str, id: &str, play_session_id: String) -> Option<PlayDto> {
    if source == "live" {
        let sid = id.parse::<i64>().ok()?;
        let ch = sample_channels().into_iter().find(|c| c.0 == sid)?;
        return Some(PlayDto {
            url: format!("/stream/live/{sid}.m3u8"),
            fallback_url: Some(format!("/stream/live/{sid}.ts")),
            live: true,
            title: ch.1.into(),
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
        });
    }
    let e = find_entry(source, kind, id);
    let (play_kind, play_id, title, fileinfo, dur) = match e {
        Some(e) if e.kind == "show" => (
            "episode".to_string(),
            format!("{}-s1e1", e.id),
            format!("{} S1 · E1", e.title),
            e.fileinfo.to_string(),
            e.runtime_mins * 60,
        ),
        Some(e) => (
            e.kind.to_string(),
            e.id.to_string(),
            e.title.to_string(),
            e.fileinfo.to_string(),
            e.runtime_mins * 60,
        ),
        None if kind == "episode" => (
            "episode".to_string(),
            id.to_string(),
            "Sample Episode".to_string(),
            "1080p · Dolby Digital 5.1".to_string(),
            3120,
        ),
        None => return None,
    };
    let (url, fallback_url) = match source {
        "jf" => (
            format!("/stream/jf/{play_id}"),
            Some(format!("/stream/jf/{play_id}/hls")),
        ),
        "trex" => (format!("/stream/trex/{play_kind}/{play_id}"), None),
        _ => return None,
    };
    Some(PlayDto {
        url,
        fallback_url,
        live: false,
        title,
        fileinfo,
        resume_secs: 0,
        duration_secs: dur,
        play_session_id,
        item: ItemRefDto {
            source: source.into(),
            kind: play_kind,
            id: play_id,
        },
        subtitles: Vec::new(),
        can_find_subtitles: false,
    })
}
