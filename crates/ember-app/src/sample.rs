//! Home's view model, and the `--sample` data for it: the titles and art from the approved
//! mockup (`kodi-skin/design/index.html` + `img/`), used when no config/store exists so
//! screenshots stay reproducible. Nothing here talks to the network. Real data comes from
//! `ember-data` through `map::home`.

use ember_ui::ItemRef;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    Jellyfin,
    Trex,
}

#[derive(Clone, Debug)]
pub struct Spot {
    pub title: String,
    pub meta: String,
    pub imdb: String,
    pub rt: String,
    pub aud: String,
    pub fileinfo: String,
    pub plot: String,
    pub source: Source,
    pub bg: String,
    pub logo: String,
    /// What OK opens (None in the sample set: Info then shows a sample page).
    pub item: Option<ItemRef>,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub title: String,
    /// Right-hand caption on landscape cards ("1h 27m left", "S1 · E7").
    pub sub: String,
    pub image: String,
    /// Played fraction 0..=1 (landscape cards).
    pub progress: f32,
    pub watched: bool,
    pub item: Option<ItemRef>,
    /// Continue Watching: what Play resumes (an episode for shows) and where.
    pub play: Option<(ItemRef, Option<f64>)>,
    /// Trending rows: the `#n` rank tag (skin `EmberRankTag`).
    pub rank: Option<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowKind {
    /// 340x191 cards with a progress bar (Continue watching).
    Landscape,
    /// 191x287 posters.
    Poster,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub title: String,
    pub kind: RowKind,
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, Default)]
pub struct HomeData {
    pub spots: Vec<Spot>,
    pub rows: Vec<Row>,
}

pub fn home(dir: &str) -> HomeData {
    let p = |name: &str| format!("{dir}/{name}");
    let spot = |key: &str,
                title: &str,
                meta: &str,
                imdb: &str,
                rt: &str,
                aud: &str,
                fileinfo: &str,
                source,
                plot: &str| {
        let (bg, logo) = if key == "show" {
            (p("show_bg.jpg"), p("show_logo.png"))
        } else {
            (
                p(&format!("sp_{key}_bg.jpg")),
                p(&format!("sp_{key}_logo.png")),
            )
        };
        Spot {
            title: title.into(),
            meta: meta.into(),
            imdb: imdb.into(),
            rt: rt.into(),
            aud: aud.into(),
            fileinfo: fileinfo.into(),
            plot: plot.into(),
            source,
            bg,
            logo,
            item: None,
        }
    };
    let spots = vec![
        spot("saltburn", "Saltburn", "2023 · 2h 11m · Drama, Thriller", "7.0", "71%", "78%",
            "4K HDR · Dolby Atmos 5.1", Source::Jellyfin,
            "Struggling to find his place at Oxford, Oliver Quick is drawn into the world of the charming, aristocratic Felix Catton, who invites him to Saltburn, his eccentric family's sprawling estate, for a summer never to be forgotten."),
        spot("nobody2", "Nobody 2", "2025 · 1h 29m · Action, Thriller", "6.6", "78%", "84%",
            "", Source::Trex,
            "Former assassin Hutch Mansell takes his family on a nostalgic vacation to a small-town theme park, only to be pulled back into violence by a corrupt operator, a crooked sheriff and a ruthless crime boss."),
        spot("show", "Widow's Bay", "2026 · 1 season · Drama, Mystery", "7.9", "94%", "88%",
            "1080p · Dolby Digital 5.1", Source::Jellyfin,
            "The mayor of a New England town resolves to turn it into the next tourist hot spot, despite local warnings that it's cursed."),
        spot("vertigo", "Vertigo", "1958 · 2h 8m · Mystery, Thriller", "8.2", "93%", "93%",
            "1080p · AC3 5.1", Source::Jellyfin,
            "A retired San Francisco detective suffering from acrophobia investigates the strange activities of an old friend's wife, all the while becoming dangerously obsessed with her."),
        spot("coyote", "Coyote vs. Acme", "2026 · 1h 43m · Comedy, Family", "7.4", "88%", "91%",
            "1080p · Dolby Digital+ 5.1", Source::Jellyfin,
            "After Acme products fail him one too many times in his pursuit of the Roadrunner, Wile E. Coyote hires a billboard lawyer to sue the Acme Corporation."),
    ];

    let land = |title: &str, sub: &str, img: &str, progress| Item {
        title: title.into(),
        sub: sub.into(),
        image: p(img),
        progress,
        watched: false,
        item: None,
        play: None,
        rank: None,
    };
    let cont = vec![
        land("28 Years Later", "1h 27m left", "cont0.jpg", 0.24),
        land("Camp Miasma", "1h 3m left", "cont1.jpg", 0.44),
        land("Skinamarink", "1h 10m left", "cont2.jpg", 0.29),
        land("The Batman", "2h 3m left", "cont3.jpg", 0.30),
        land("Widow's Bay", "S1 · E7", "ep2.jpg", 0.40),
        land("What to Expect on Your Trip", "S1 · E5", "ep0.jpg", 0.72),
        land("Our History", "S1 · E6", "ep1.jpg", 0.10),
    ];

    let jf = [
        "Tokyo Story",
        "The Rules of the Game",
        "8½",
        "Citizen Kane",
        "Vertigo",
        "Other Mommy",
        "Resident Evil",
        "Never After Dark",
        "Coyote vs. Acme",
        "The Babadook",
        "Camp Miasma",
        "Moana",
        "Mārama",
        "Practical Magic",
        "The Witches",
        "The Invite",
    ];
    let because = jf
        .iter()
        .enumerate()
        .map(|(i, t)| Item {
            title: t.to_string(),
            sub: String::new(),
            image: p(&format!("jf{i}.jpg")),
            progress: 0.0,
            watched: false,
            item: None,
            play: None,
            rank: None,
        })
        .collect();

    let tx = [
        (0, "Verity"),
        (1, "The Odyssey"),
        (2, "Primetime"),
        (3, "Resident Evil"),
        (4, "Fall 2: Deadpoint"),
        (5, "By Any Means"),
        (7, "Spider-Man: Brand New Day"),
        (9, "Runner"),
        (20, "Gentle Monster"),
        (23, "Heartland"),
        (21, "Yoh Bestie"),
        (26, "Sacrifice"),
    ];
    let mylist = tx
        .iter()
        .enumerate()
        .map(|(i, (n, t))| Item {
            title: t.to_string(),
            sub: String::new(),
            image: p(&format!("tx{n}.jpg")),
            progress: 0.0,
            watched: matches!(i, 3 | 6),
            item: None,
            play: None,
            rank: None,
        })
        .collect();

    HomeData {
        spots,
        rows: vec![
            Row {
                title: "Continue watching".into(),
                kind: RowKind::Landscape,
                items: cont,
            },
            Row {
                title: "Because you watched Vertigo".into(),
                kind: RowKind::Poster,
                items: because,
            },
            Row {
                title: "My List".into(),
                kind: RowKind::Poster,
                items: mylist,
            },
        ],
    }
}
