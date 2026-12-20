//! Built-in `--sample` data with parity to `ember-app/src/sample.rs`, enabling full
//! API and LG webOS UI testing without real Jellyfin or Xtream credentials.

use std::collections::{HashMap, HashSet};

use crate::art::ArtRegistry;
use crate::dto::*;
use ember_data::model::{Profile, ProfileId, Programme, SubtitleLang};
use ember_data::store::{normalize_profile_name, valid_pin, ProfileError};

/// `(source, kind, id)` of a sample item.
type Key = (String, String, String);

fn key(source: &str, kind: &str, id: &str) -> Key {
    (source.to_string(), kind.to_string(), id.to_string())
}

/// Same threshold as the store: at or past 92 % counts as watched.
const DONE: f64 = 0.92;
/// Positions under this many seconds are not remembered (as in the store).
const MIN_POSITION: i64 = 30;

/// A profile in sample mode; the PIN is kept plain (in memory only).
#[derive(Clone, Debug)]
struct SampleProfile {
    id: i64,
    name: String,
    color: u8,
    pin: String,
    autoplay: bool,
    subtitle_lang: SubtitleLang,
}

impl SampleProfile {
    fn to_profile(&self) -> Profile {
        Profile {
            id: ProfileId(self.id),
            name: self.name.clone(),
            color: self.color,
            has_pin: !self.pin.is_empty(),
            autoplay: self.autoplay,
            subtitle_lang: self.subtitle_lang,
        }
    }
}

/// One profile's watch state and My List in sample mode.
#[derive(Default)]
pub struct SampleUser {
    pub my_list: HashSet<Key>,
    pub watched: HashSet<Key>,
    /// In-progress items: `(position, duration, update sequence)`.
    pub progress: HashMap<Key, (i64, i64, u64)>,
}

impl SampleUser {
    pub fn is_in_my_list(&self, source: &str, kind: &str, id: &str) -> bool {
        self.my_list.contains(&key(source, kind, id))
    }

    pub fn is_watched(&self, source: &str, kind: &str, id: &str) -> bool {
        self.watched.contains(&key(source, kind, id))
    }

    /// Resume position, when the item is in progress and not watched.
    pub fn resume(&self, source: &str, kind: &str, id: &str) -> Option<(i64, i64)> {
        let k = key(source, kind, id);
        if self.watched.contains(&k) {
            return None;
        }
        self.progress.get(&k).map(|&(pos, total, _)| (pos, total))
    }
}

/// Mutable overlay for interactive sample mode: profiles, and per profile My List toggles,
/// watched marks and playback progress.
pub struct SampleState {
    profiles: Vec<SampleProfile>,
    users: HashMap<i64, SampleUser>,
    next_id: i64,
    seq: u64,
    empty: SampleUser,
}

impl Default for SampleState {
    fn default() -> Self {
        Self::new()
    }
}

impl SampleState {
    /// Two seeded profiles (`Han` with English and `Nur` with Turkish), with the sample library's
    /// My List, watched marks and Continue watching on profile 1.
    pub fn new() -> Self {
        let mut s = Self {
            profiles: vec![
                SampleProfile {
                    id: ProfileId::DEFAULT.0,
                    name: "Han".into(),
                    color: 0,
                    pin: String::new(),
                    autoplay: true,
                    subtitle_lang: SubtitleLang::En,
                },
                SampleProfile {
                    id: 2,
                    name: "Nur".into(),
                    color: 1,
                    pin: String::new(),
                    autoplay: true,
                    subtitle_lang: SubtitleLang::Tr,
                },
            ],
            users: HashMap::new(),
            next_id: 3,
            seq: 0,
            empty: SampleUser::default(),
        };
        let home = ProfileId::DEFAULT;
        for id in ["tx0", "tx1", "tx2", "tx3", "tx4", "tx5"] {
            s.user_mut(home).my_list.insert(key("trex", "movie", id));
        }
        for (src, kind, id) in [
            ("trex", "movie", "tx3"),
            ("trex", "movie", "tx7"),
            ("jf", "episode", "jf-wb-s1e1"),
            ("trex", "episode", "tx-show-1-s1e1"),
            ("trex", "episode", "tx-show-2-s1e1"),
        ] {
            s.user_mut(home).watched.insert(key(src, kind, id));
        }
        // Oldest first: Continue watching lists the newest first.
        for (src, kind, id, pos, total) in [
            ("jf", "episode", "jf-wb-s1e2", 1240, EP_DURATION),
            ("jf", "movie", "jf-vertigo", 3379, 128 * 60),
            ("jf", "movie", "jf-saltburn", 1886, 131 * 60),
        ] {
            s.put_progress(home, key(src, kind, id), pos, total);
        }
        s
    }

    fn put_progress(&mut self, profile: ProfileId, k: Key, pos: i64, total: i64) {
        self.seq += 1;
        let seq = self.seq;
        self.user_mut(profile).progress.insert(k, (pos, total, seq));
    }

    /// `profile`'s state (empty for an unknown profile).
    pub fn user(&self, profile: ProfileId) -> &SampleUser {
        self.users.get(&profile.0).unwrap_or(&self.empty)
    }

    fn user_mut(&mut self, profile: ProfileId) -> &mut SampleUser {
        self.users.entry(profile.0).or_default()
    }

    // ------------------------------------------------------------ profiles

    pub fn profiles(&self) -> Vec<Profile> {
        self.profiles.iter().map(SampleProfile::to_profile).collect()
    }

    pub fn profile(&self, id: ProfileId) -> Option<Profile> {
        self.find(id).map(SampleProfile::to_profile)
    }

    fn find(&self, id: ProfileId) -> Option<&SampleProfile> {
        self.profiles.iter().find(|p| p.id == id.0)
    }

    fn find_mut(&mut self, id: ProfileId) -> Result<&mut SampleProfile, ProfileError> {
        self.profiles
            .iter_mut()
            .find(|p| p.id == id.0)
            .ok_or(ProfileError::NotFound)
    }

    pub fn create_profile(&mut self, name: &str, color: u8) -> Result<Profile, ProfileError> {
        let name = normalize_profile_name(name).ok_or(ProfileError::InvalidName)?;
        let p = SampleProfile {
            id: self.next_id,
            name,
            color: color % 8,
            pin: String::new(),
            autoplay: true,
            subtitle_lang: SubtitleLang::En,
        };
        self.next_id += 1;
        self.profiles.push(p.clone());
        Ok(p.to_profile())
    }

    pub fn rename_profile(&mut self, id: ProfileId, name: &str) -> Result<(), ProfileError> {
        let name = normalize_profile_name(name).ok_or(ProfileError::InvalidName)?;
        self.find_mut(id)?.name = name;
        Ok(())
    }

    pub fn set_profile_color(&mut self, id: ProfileId, color: u8) -> Result<(), ProfileError> {
        self.find_mut(id)?.color = color % 8;
        Ok(())
    }

    pub fn set_profile_autoplay(&mut self, id: ProfileId, on: bool) -> Result<(), ProfileError> {
        self.find_mut(id)?.autoplay = on;
        Ok(())
    }

    pub fn set_profile_subtitle_lang(
        &mut self,
        id: ProfileId,
        lang: SubtitleLang,
    ) -> Result<(), ProfileError> {
        self.find_mut(id)?.subtitle_lang = lang;
        Ok(())
    }

    pub fn set_profile_pin(&mut self, id: ProfileId, pin: Option<&str>) -> Result<(), ProfileError> {
        let pin = match pin {
            Some(p) if valid_pin(p) => p.to_string(),
            Some(_) => return Err(ProfileError::InvalidPin),
            None => String::new(),
        };
        self.find_mut(id)?.pin = pin;
        Ok(())
    }

    /// True when `pin` unlocks the profile, or the profile has no PIN.
    pub fn check_profile_pin(&self, id: ProfileId, pin: &str) -> Result<bool, ProfileError> {
        let p = self.find(id).ok_or(ProfileError::NotFound)?;
        Ok(p.pin.is_empty() || p.pin == pin)
    }

    pub fn delete_profile(&mut self, id: ProfileId) -> Result<(), ProfileError> {
        if id == ProfileId::DEFAULT {
            return Err(ProfileError::CannotDeleteDefault);
        }
        let before = self.profiles.len();
        self.profiles.retain(|p| p.id != id.0);
        if self.profiles.len() == before {
            return Err(ProfileError::NotFound);
        }
        self.users.remove(&id.0);
        Ok(())
    }

    // ------------------------------------------------------------ user state

    pub fn toggle_my_list(&mut self, profile: ProfileId, source: &str, kind: &str, id: &str) -> bool {
        let k = key(source, kind, id);
        let list = &mut self.user_mut(profile).my_list;
        if list.remove(&k) {
            false
        } else {
            list.insert(k);
            true
        }
    }

    /// Watched marks the item (a show: all its episodes) finished; unwatched clears it.
    pub fn set_watched(&mut self, profile: ProfileId, source: &str, kind: &str, id: &str, w: bool) {
        let mut keys = vec![key(source, kind, id)];
        if kind == "show" {
            if let Some(show) = find_entry(source, kind, id) {
                keys.extend(
                    SAMPLE_EPS
                        .iter()
                        .map(|ep| key(source, "episode", &ep_id(show, ep))),
                );
            }
        }
        let user = self.user_mut(profile);
        for k in keys {
            user.progress.remove(&k);
            if w {
                user.watched.insert(k);
            } else {
                user.watched.remove(&k);
            }
        }
    }

    /// Playback progress, like `Store::record_progress` (+ `mark_finished` when `finished`).
    pub fn record_progress(
        &mut self,
        profile: ProfileId,
        source: &str,
        kind: &str,
        id: &str,
        (pos, total): (i64, i64),
        finished: bool,
    ) {
        if kind == "show" {
            return;
        }
        let k = key(source, kind, id);
        if total > 0 && pos >= MIN_POSITION {
            if pos as f64 / total as f64 >= DONE {
                let user = self.user_mut(profile);
                user.progress.remove(&k);
                user.watched.insert(k.clone());
            } else {
                self.user_mut(profile).watched.remove(&k);
                self.put_progress(profile, k.clone(), pos, total);
            }
        }
        if finished {
            let user = self.user_mut(profile);
            user.progress.remove(&k);
            user.watched.insert(k);
        }
    }
}

/// One episode of every sample show: 3 in season 1, 2 in season 2.
struct SampleEp {
    season: i32,
    episode: i32,
    title: &'static str,
    plot: &'static str,
    thumb: &'static str,
}

const SAMPLE_EPS: &[SampleEp] = &[
    SampleEp {
        season: 1,
        episode: 1,
        title: "Arrival",
        plot: "The mayor welcomes the first wave of visitors to Widow's Bay.",
        thumb: "ep0.jpg",
    },
    SampleEp {
        season: 1,
        episode: 2,
        title: "Low Tide",
        plot: "Strange lights appear beyond the breakwater as storms roll in.",
        thumb: "ep1.jpg",
    },
    SampleEp {
        season: 1,
        episode: 3,
        title: "Harbor Bell",
        plot: "A century-old diary hints at why the lighthouse was sealed.",
        thumb: "ep2.jpg",
    },
    SampleEp {
        season: 2,
        episode: 1,
        title: "Undertow",
        plot: "A new season opens with the town divided over the summer festival.",
        thumb: "ep1.jpg",
    },
    SampleEp {
        season: 2,
        episode: 2,
        title: "Lantern Night",
        plot: "The festival lanterns are lit and something answers from the sea.",
        thumb: "ep0.jpg",
    },
];

/// Sample episode length in seconds.
const EP_DURATION: i64 = 3120;

fn sample_seasons() -> Vec<i32> {
    let mut s: Vec<i32> = SAMPLE_EPS.iter().map(|e| e.season).collect();
    s.dedup();
    s
}

/// Episode id: `<show prefix>-s<season>e<episode>` (`jf-wb-s1e2`, `tx-show-1-s2e1`).
fn ep_id(show: &SampleEntry, ep: &SampleEp) -> String {
    let prefix = if show.id == "jf-widows-bay" {
        "jf-wb"
    } else {
        show.id
    };
    format!("{prefix}-s{}e{}", ep.season, ep.episode)
}

/// The show and index into [`SAMPLE_EPS`] of a sample episode id.
fn find_episode(source: &str, id: &str) -> Option<(&'static SampleEntry, usize)> {
    JF_SHOWS
        .iter()
        .chain(TREX_SHOWS.iter())
        .filter(|s| s.source == source)
        .find_map(|show| {
            SAMPLE_EPS
                .iter()
                .position(|ep| ep_id(show, ep) == id)
                .map(|i| (show, i))
        })
}

fn ep_ref(show: &SampleEntry, ep: &SampleEp) -> ItemRefDto {
    ItemRefDto {
        source: show.source.into(),
        kind: "episode".into(),
        id: ep_id(show, ep),
    }
}

fn left(pos: i64, total: i64) -> String {
    let mins = ((total - pos).max(0) + 59) / 60;
    let (h, m) = (mins / 60, mins % 60);
    if h > 0 {
        format!("{h}h {m}m left")
    } else {
        format!("{m}m left")
    }
}

fn progress_of(resume: Option<(i64, i64)>) -> (i64, f32) {
    match resume {
        Some((pos, total)) if total > 0 => (pos, (pos as f32 / total as f32).clamp(0.0, 1.0)),
        Some((pos, _)) => (pos, 0.0),
        None => (0, 0.0),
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
        let n = sample_seasons().len();
        format!("{} · {n} seasons · {}", e.year, e.genres)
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

pub fn home(dir: &str, sample: &SampleUser, art: &mut ArtRegistry) -> HomeDto {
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

    let mut in_progress: Vec<(&Key, &(i64, i64, u64))> = sample
        .progress
        .iter()
        .filter(|(k, _)| !sample.watched.contains(*k))
        .collect();
    in_progress.sort_by_key(|e| std::cmp::Reverse(e.1 .2));
    let cont: Vec<CardDto> = in_progress
        .into_iter()
        .filter_map(|((src, kind, id), &(pos, total, _))| {
            let progress = progress_of(Some((pos, total))).1;
            if kind == "episode" {
                let (show, i) = find_episode(src, id)?;
                let ep = &SAMPLE_EPS[i];
                Some(CardDto {
                    item: ep_ref(show, ep),
                    title: show.title.into(),
                    sub: episode_label(ep.season, ep.episode),
                    year: Some(show.year),
                    image: art.register(&p(dir, ep.thumb)),
                    progress,
                    watched: false,
                    episode: Some((ep.season, ep.episode)),
                    rank: None,
                })
            } else {
                let e = find_entry(src, kind, id)?;
                Some(CardDto {
                    item: ItemRefDto {
                        source: e.source.into(),
                        kind: e.kind.into(),
                        id: e.id.into(),
                    },
                    title: e.title.into(),
                    sub: left(pos, total),
                    year: Some(e.year),
                    image: art.register(&p(dir, e.backdrop)),
                    progress,
                    watched: false,
                    episode: None,
                    rank: None,
                })
            }
        })
        .collect();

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
            watched: sample.is_watched(e.source, e.kind, e.id),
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
            watched: sample.is_watched(e.source, e.kind, e.id),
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
    if !cont.is_empty() {
        rows.push(RowDto {
            id: "continue".into(),
            title: "Continue watching".into(),
            kind: "landscape",
            items: cont,
        });
    }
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
    sample: &SampleUser,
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
            let watched = sample.is_watched(e.source, e.kind, e.id);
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
    sample: &SampleUser,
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
            watched: sample.is_watched(e.source, e.kind, e.id),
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
            watched: sample.is_watched(e.source, e.kind, e.id),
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
    sample: &SampleUser,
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
            watched: sample.is_watched(e.source, e.kind, e.id),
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
    sample: &SampleUser,
    art: &mut ArtRegistry,
    source: &str,
    id: &str,
    season: i32,
) -> EpisodesDto {
    let list = match find_entry(source, "show", id) {
        Some(show) => SAMPLE_EPS
            .iter()
            .filter(|ep| ep.season == season)
            .map(|ep| episode_dto(dir, sample, art, show, ep))
            .collect(),
        None => Vec::new(),
    };
    EpisodesDto {
        season,
        episodes: list,
    }
}

fn episode_dto(
    dir: &str,
    sample: &SampleUser,
    art: &mut ArtRegistry,
    show: &SampleEntry,
    ep: &SampleEp,
) -> EpisodeDto {
    let item = ep_ref(show, ep);
    let watched = sample.is_watched(&item.source, "episode", &item.id);
    let (resume_secs, progress) = progress_of(sample.resume(&item.source, "episode", &item.id));
    EpisodeDto {
        item,
        season: ep.season,
        episode: ep.episode,
        title: ep.title.into(),
        plot: ep.plot.into(),
        thumb: art.register(&p(dir, ep.thumb)),
        duration_secs: EP_DURATION,
        watched,
        resume_secs,
        progress,
        fileinfo: "1080p · Dolby Digital 5.1".into(),
    }
}

/// The episode Play starts for a show: the first not watched (in progress or not), else
/// the first.
fn show_play_target(sample: &SampleUser, show: &SampleEntry) -> usize {
    SAMPLE_EPS
        .iter()
        .position(|ep| !sample.is_watched(show.source, "episode", &ep_id(show, ep)))
        .unwrap_or(0)
}

pub fn details(
    dir: &str,
    sample: &SampleUser,
    art: &mut ArtRegistry,
    source: &str,
    kind: &str,
    id: &str,
) -> Option<DetailsDto> {
    let e = find_entry(source, kind, id)?;
    let is_show = e.kind == "show";
    let seasons = if is_show { sample_seasons() } else { Vec::new() };
    let eps = if is_show {
        episodes(dir, sample, art, source, id, 1).episodes
    } else {
        Vec::new()
    };
    let (play_label, play, resume_secs, progress) = if is_show {
        let ep = &SAMPLE_EPS[show_play_target(sample, e)];
        let item = ep_ref(e, ep);
        let resume = sample.resume(&item.source, "episode", &item.id);
        let (resume_secs, progress) = progress_of(resume);
        let verb = if resume_secs > 0 { "Resume" } else { "Play" };
        (
            format!("{verb} {}", episode_label(ep.season, ep.episode)),
            Some(item),
            resume_secs,
            progress,
        )
    } else {
        let (resume_secs, progress) = progress_of(sample.resume(e.source, e.kind, e.id));
        (
            if resume_secs > 0 { "Resume" } else { "Play" }.into(),
            Some(ItemRefDto {
                source: e.source.into(),
                kind: e.kind.into(),
                id: e.id.into(),
            }),
            resume_secs,
            progress,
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
        watched: sample.is_watched(e.source, e.kind, e.id),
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

/// `/api/play` in sample mode, for `profile` (its autoplay setting and resume positions).
pub fn play(
    dir: &str,
    sample: &SampleState,
    profile: ProfileId,
    art: &mut ArtRegistry,
    (source, kind, id): (&str, &str, &str),
    play_session_id: String,
) -> Option<PlayDto> {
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
            default_subtitle_lang: None,
            autoplay: false,
            next: None,
        });
    }
    let user = sample.user(profile);
    let active_prof = sample.profile(profile);
    let autoplay_on = active_prof.as_ref().is_some_and(|p| p.autoplay);
    let default_subtitle_lang = Some(
        active_prof
            .map(|p| p.subtitle_lang)
            .unwrap_or_default()
            .as_str()
            .to_string(),
    );
    let episode = match kind {
        "show" => find_entry(source, kind, id).map(|show| (show, show_play_target(user, show))),
        "episode" => Some(find_episode(source, id)?),
        _ => None,
    };
    let (item, title, fileinfo, dur, next) = match episode {
        Some((show, i)) => {
            let ep = &SAMPLE_EPS[i];
            let next = SAMPLE_EPS.get(i + 1).map(|n| NextDto {
                item: ep_ref(show, n),
                title: n.title.into(),
                label: episode_label(n.season, n.episode),
                show_title: show.title.into(),
                thumb: Some(art.register(&p(dir, n.thumb))).filter(|t| !t.is_empty()),
            });
            (
                ep_ref(show, ep),
                format!("{} {}", show.title, episode_label(ep.season, ep.episode)),
                show.fileinfo.to_string(),
                EP_DURATION,
                next,
            )
        }
        None => {
            let e = find_entry(source, kind, id).filter(|e| e.kind == "movie")?;
            (
                ItemRefDto {
                    source: e.source.into(),
                    kind: e.kind.into(),
                    id: e.id.into(),
                },
                e.title.to_string(),
                e.fileinfo.to_string(),
                e.runtime_mins * 60,
                None,
            )
        }
    };
    let (url, fallback_url) = match source {
        "jf" => (
            format!("/stream/jf/{}", item.id),
            Some(format!("/stream/jf/{}/hls", item.id)),
        ),
        "trex" => (format!("/stream/trex/{}/{}", item.kind, item.id), None),
        _ => return None,
    };
    let resume_secs = progress_of(user.resume(&item.source, &item.kind, &item.id)).0;
    let autoplay = autoplay_on && item.kind == "episode";
    Some(PlayDto {
        url,
        fallback_url,
        live: false,
        title,
        fileinfo,
        resume_secs,
        duration_secs: dur,
        play_session_id,
        item,
        subtitles: Vec::new(),
        can_find_subtitles: false,
        default_subtitle_lang,
        autoplay,
        next,
    })
}
