//! Plain data the UI reads. Every struct is owned and `Clone`, with no database or network
//! handles, so screens can keep them across frames. Image fields hold either a local file path
//! (art cache, picons) or an `http(s)` URL; neither ever carries a credential.

use std::fmt;

/// Where an item plays from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    Jellyfin,
    /// The Xtream Codes VOD provider ("Trex").
    Trex,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Jellyfin => "jf",
            Source::Trex => "trex",
        }
    }

    pub fn parse(s: &str) -> Option<Source> {
        match s {
            "jf" => Some(Source::Jellyfin),
            "trex" => Some(Source::Trex),
            _ => None,
        }
    }
}

/// What an item is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Movie,
    Show,
    Episode,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Movie => "movie",
            Kind::Show => "show",
            Kind::Episode => "episode",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "movie" => Some(Kind::Movie),
            "show" => Some(Kind::Show),
            "episode" => Some(Kind::Episode),
            _ => None,
        }
    }
}

/// Identity of a playable or browsable item: Jellyfin item id, or Trex stream / series /
/// episode id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemRef {
    pub source: Source,
    pub kind: Kind,
    pub id: String,
}

impl ItemRef {
    pub fn new(source: Source, kind: Kind, id: impl Into<String>) -> ItemRef {
        ItemRef {
            source,
            kind,
            id: id.into(),
        }
    }

    pub fn jf(kind: Kind, id: impl Into<String>) -> ItemRef {
        ItemRef::new(Source::Jellyfin, kind, id)
    }

    pub fn trex(kind: Kind, id: impl Into<String>) -> ItemRef {
        ItemRef::new(Source::Trex, kind, id)
    }
}

impl fmt::Display for ItemRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}:{}",
            self.source.as_str(),
            self.kind.as_str(),
            self.id
        )
    }
}

/// A household profile. Watch history and My List are kept per profile
/// ([`crate::store::Store::profiles`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProfileId(pub i64);

impl ProfileId {
    /// Profile 1 (`Home`): always exists, cannot be deleted, owns the Jellyfin server writes.
    pub const DEFAULT: ProfileId = ProfileId(1);
}

impl fmt::Display for ProfileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Preferred default subtitle language for a profile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SubtitleLang {
    #[default]
    En,
    Tr,
}

impl SubtitleLang {
    pub fn as_str(self) -> &'static str {
        match self {
            SubtitleLang::En => "en",
            SubtitleLang::Tr => "tr",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SubtitleLang::En => "English",
            SubtitleLang::Tr => "Turkish",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "en" => Some(SubtitleLang::En),
            "tr" => Some(SubtitleLang::Tr),
            _ => None,
        }
    }

    /// Whether a subtitle track's language code or title matches this preference.
    pub fn matches_track(self, lang: &str, title: &str) -> bool {
        let l = lang.trim().to_ascii_lowercase();
        let t = title.trim().to_ascii_lowercase();
        match self {
            SubtitleLang::En => {
                l == "en"
                    || l == "eng"
                    || l == "english"
                    || l.starts_with("en-")
                    || l.starts_with("en_")
                    || t.contains("english")
            }
            SubtitleLang::Tr => {
                l == "tr"
                    || l == "tur"
                    || l == "turkish"
                    || l == "türkçe"
                    || l.starts_with("tr-")
                    || l.starts_with("tr_")
                    || t.contains("turkish")
                    || t.contains("türkçe")
            }
        }
    }

    /// mpv `slang` property value for this language.
    pub fn mpv_slang(self) -> &'static str {
        match self {
            SubtitleLang::En => "en,eng",
            SubtitleLang::Tr => "tr,tur",
        }
    }
}

/// A profile as the picker and Settings show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub id: ProfileId,
    pub name: String,
    /// Index into the 8-colour avatar palette (0..8).
    pub color: u8,
    pub has_pin: bool,
    /// Up-next autoplay of the next episode.
    pub autoplay: bool,
    /// Default subtitle language for VOD playback.
    pub subtitle_lang: SubtitleLang,
}

/// The episode after another one ([`crate::store::Store::next_episode`]).
#[derive(Clone, Debug, PartialEq)]
pub struct NextEpisode {
    pub item: ItemRef,
    pub show_title: String,
    pub season: i32,
    pub episode: i32,
    /// Episode title (may be empty).
    pub title: String,
    /// Episode thumb, else the show's backdrop; local path or URL like [`Episode::thumb`].
    /// `None` when neither is known.
    pub thumb: Option<String>,
}

/// Card shape of a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    /// 340×191 cards with a progress bar (Continue Watching).
    Landscape,
    /// 191×287 posters.
    Poster,
}

/// One card in a row or a poster wall.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub item: ItemRef,
    /// Title; for episodes the show title.
    pub title: String,
    /// Right-hand caption: `S1 · E7`, `1h 27m left`, or empty.
    pub sub: String,
    pub year: Option<i32>,
    /// Poster for poster rows; episode thumb / backdrop for landscape rows.
    pub image: String,
    /// Played fraction 0..=1 (0 when not started).
    pub progress: f32,
    pub watched: bool,
    /// `(season, episode)` for episode cards.
    pub episode: Option<(i32, i32)>,
}

/// A home row (My List, Continue watching, discovery rows, Trending / New movies and shows)
/// or a Trex browse row.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Stable id. Home: `my_list`, `continue`, `daily_picks`, `daily_theme`, `profile_picks`,
    /// `trex_movie_trend`, `trex_show_trend`, `trex_movie_new`, `trex_show_new`;
    /// Trex browse: `trex_new`, `trex_trending`.
    pub id: &'static str,
    pub title: String,
    pub kind: RowKind,
    pub items: Vec<Card>,
}

/// MDBList ratings, preformatted (`7.8`, `92%`); empty when unknown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ratings {
    pub imdb: String,
    /// Rotten Tomatoes critics.
    pub rt: String,
    /// Rotten Tomatoes audience ("popcorn").
    pub aud: String,
}

/// One Spotlight slide.
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub item: ItemRef,
    pub title: String,
    /// `2024 · 2h 10m · Drama, Thriller` (or `3 seasons` for shows).
    pub meta: String,
    pub ratings: Ratings,
    /// `1080p · Dolby Digital+ 5.1`, empty when unknown.
    pub fileinfo: String,
    pub plot: String,
    pub backdrop: String,
    pub logo: String,
}

/// Everything on Home, in display order. Empty rows are left out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Home {
    pub spotlight: Vec<Spot>,
    pub rows: Vec<Row>,
}

/// Cast or crew member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    /// Character, or `Director` / `Created by`.
    pub role: String,
    pub image: String,
}

/// The Info page.
#[derive(Clone, Debug, PartialEq)]
pub struct Details {
    pub item: ItemRef,
    pub title: String,
    pub year: Option<i32>,
    pub runtime_mins: i64,
    /// Genres, first two, joined.
    pub genres: String,
    /// Line 1 without the `Ends HH:MM` part (the UI adds that, it changes every minute).
    pub meta: String,
    pub ratings: Ratings,
    pub fileinfo: String,
    pub plot: String,
    pub poster: String,
    pub backdrop: String,
    pub logo: String,
    pub watched: bool,
    pub resume_secs: i64,
    pub progress: f32,
    pub in_my_list: bool,
    /// `Play`, `Resume`, `Play S1 · E2`, `Resume S1 · E2`.
    pub play_label: String,
    /// What Play starts: the item itself, or for a show its next episode (`None` when the show
    /// has no known episodes yet).
    pub play: Option<ItemRef>,
    pub seasons: Vec<i32>,
    pub cast: Vec<Person>,
    pub imdb: Option<String>,
    pub tmdb: Option<String>,
    /// True when provider details (Trex `get_vod_info` / `get_series_info`) or MDBList
    /// ratings are missing or older than their TTL: ask [`crate::sync::SyncHandle::fetch_details`]
    /// and redraw on [`crate::sync::Change::Details`].
    pub stale: bool,
}

/// One episode in the Info page's episode list.
#[derive(Clone, Debug, PartialEq)]
pub struct Episode {
    pub item: ItemRef,
    pub season: i32,
    pub episode: i32,
    pub title: String,
    pub plot: String,
    pub thumb: String,
    pub duration_secs: i64,
    pub watched: bool,
    pub resume_secs: i64,
    pub progress: f32,
    pub fileinfo: String,
}

/// Trex sort order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrexSort {
    /// Newest additions first (the default).
    #[default]
    Added,
    /// Best rated first; CAM copies last.
    Rating,
}

/// A Trex search/filter request. `kind` is `Movie` or `Show`.
#[derive(Clone, Debug, PartialEq)]
pub struct TrexQuery {
    pub kind: Kind,
    /// Free text, matched as a substring of the normalised title.
    pub text: String,
    pub category: Option<String>,
    pub year: Option<i32>,
    pub sort: TrexSort,
    pub offset: u32,
    pub limit: u32,
}

impl TrexQuery {
    pub fn new(kind: Kind) -> TrexQuery {
        TrexQuery {
            kind,
            text: String::new(),
            category: None,
            year: None,
            sort: TrexSort::Added,
            offset: 0,
            limit: 64,
        }
    }
}

/// One page of results plus the total, for virtualised scrolling.
#[derive(Clone, Debug, PartialEq)]
pub struct Page<T> {
    pub total: u32,
    pub offset: u32,
    pub items: Vec<T>,
}

/// A Trex VOD category.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Category {
    pub id: String,
    pub name: String,
}

/// Jellyfin wall order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WallSort {
    #[default]
    Title,
    DateAdded,
    Year,
}

/// A live TV channel group card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveGroup {
    pub id: String,
    pub name: String,
    pub count: u32,
    /// Up to two logos of different channels.
    pub logos: Vec<String>,
}

/// A live TV channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Channel {
    pub stream_id: i64,
    pub name: String,
    pub num: i64,
    /// Provider logo URL.
    pub icon: String,
    /// Local transparent picon, when one exists for this channel.
    pub picon: Option<String>,
    pub group_id: String,
    pub epg_id: String,
}

/// What Play needs to start an item: build the URL with
/// [`crate::clients::xtream::Xtream::stream_url`] or [`crate::clients::jellyfin::Jellyfin::stream_url`].
#[derive(Clone, Debug, PartialEq)]
pub struct PlayTarget {
    pub item: ItemRef,
    /// Container extension (Trex) such as `mkv`; empty for Jellyfin.
    pub ext: String,
    pub title: String,
    pub resume_secs: i64,
    pub duration_secs: i64,
}

/// One programme of the Live TV guide. Times are unix seconds (UTC); format them for the
/// screen with [`crate::epg::local_clock`] or [`Programme::span`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Programme {
    pub title: String,
    pub start: i64,
    pub stop: i64,
    /// Synopsis; often empty.
    pub description: String,
}

impl Programme {
    /// `"21:00 – 22:00"` in the box's local time.
    pub fn span(&self) -> String {
        format!(
            "{} – {}",
            crate::epg::local_clock(self.start),
            crate::epg::local_clock(self.stop)
        )
    }

    /// Elapsed fraction at unix time `at` (0…1), for a progress bar.
    pub fn progress(&self, at: i64) -> f32 {
        if self.stop <= self.start {
            return 0.0;
        }
        ((at - self.start) as f64 / (self.stop - self.start) as f64).clamp(0.0, 1.0) as f32
    }
}

/// What is on a channel now and next ([`crate::store::Store::epg_now_next`]). Both are
/// `None` for channels without guide data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NowNext {
    pub stream_id: i64,
    pub now: Option<Programme>,
    pub next: Option<Programme>,
}
