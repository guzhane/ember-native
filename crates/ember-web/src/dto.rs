//! JSON DTOs for the `ember-web` LAN API.

use ember_data::model as dm;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemRefDto {
    pub source: String,
    pub kind: String,
    pub id: String,
}

impl From<&dm::ItemRef> for ItemRefDto {
    fn from(r: &dm::ItemRef) -> Self {
        Self {
            source: r.source.as_str().to_string(),
            kind: r.kind.as_str().to_string(),
            id: r.id.clone(),
        }
    }
}

impl ItemRefDto {
    pub fn to_data_ref(&self) -> Option<dm::ItemRef> {
        let source = dm::Source::parse(&self.source)?;
        let kind = dm::Kind::parse(&self.kind)?;
        Some(dm::ItemRef::new(source, kind, self.id.clone()))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RatingsDto {
    pub imdb: String,
    pub rt: String,
    pub aud: String,
}

impl From<&dm::Ratings> for RatingsDto {
    fn from(r: &dm::Ratings) -> Self {
        Self {
            imdb: r.imdb.clone(),
            rt: r.rt.clone(),
            aud: r.aud.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct SourcesDto {
    pub jellyfin: bool,
    pub trex: bool,
    pub live: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct HealthDto {
    pub ok: bool,
    pub version: &'static str,
    pub sample: bool,
    pub last_sync: Option<i64>,
    pub sources: SourcesDto,
}

#[derive(Clone, Debug, Serialize)]
pub struct SpotDto {
    pub item: ItemRefDto,
    pub title: String,
    pub meta: String,
    pub ratings: RatingsDto,
    pub fileinfo: String,
    pub plot: String,
    pub backdrop: String,
    pub logo: String,
    pub source: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct CardDto {
    pub item: ItemRefDto,
    pub title: String,
    pub sub: String,
    pub year: Option<i32>,
    pub image: String,
    pub progress: f32,
    pub watched: bool,
    pub episode: Option<(i32, i32)>,
    pub rank: Option<u32>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RowDto {
    pub id: String,
    pub title: String,
    pub kind: &'static str,
    pub items: Vec<CardDto>,
}

#[derive(Clone, Debug, Serialize)]
pub struct HomeDto {
    pub spotlight: Vec<SpotDto>,
    pub rows: Vec<RowDto>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PosterDto {
    pub item: ItemRefDto,
    pub title: String,
    pub year: Option<i32>,
    pub image: String,
    pub watched: bool,
    pub tag: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rank: Option<u32>,
}

#[derive(Clone, Debug, Serialize)]
pub struct JellyfinWallDto {
    pub total: usize,
    pub offset: usize,
    pub sort: String,
    pub items: Vec<PosterDto>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CategoryDto {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct TrexBrowseDto {
    pub new: Vec<PosterDto>,
    pub trending: Vec<PosterDto>,
    pub categories: Vec<CategoryDto>,
    pub years: Vec<i32>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TrexSearchDto {
    pub total: u32,
    pub offset: u32,
    pub items: Vec<PosterDto>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CastDto {
    pub name: String,
    pub role: String,
    pub image: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct EpisodeDto {
    pub item: ItemRefDto,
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

#[derive(Clone, Debug, Serialize)]
pub struct DetailsDto {
    pub item: ItemRefDto,
    pub title: String,
    pub year: Option<i32>,
    pub runtime_mins: i64,
    pub genres: String,
    pub meta: String,
    pub ratings: RatingsDto,
    pub fileinfo: String,
    pub plot: String,
    pub poster: String,
    pub backdrop: String,
    pub logo: String,
    pub watched: bool,
    pub resume_secs: i64,
    pub progress: f32,
    pub in_my_list: bool,
    pub play_label: String,
    pub play: Option<ItemRefDto>,
    pub seasons: Vec<i32>,
    pub episodes: Vec<EpisodeDto>,
    pub cast: Vec<CastDto>,
    pub stale: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct EpisodesDto {
    pub season: i32,
    pub episodes: Vec<EpisodeDto>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProgrammeDto {
    pub title: String,
    pub start: i64,
    pub stop: i64,
    pub span: String,
    pub progress: f32,
    pub description: String,
}

impl ProgrammeDto {
    pub fn from_model(p: &dm::Programme, at: i64) -> Self {
        Self {
            title: p.title.clone(),
            start: p.start,
            stop: p.stop,
            span: p.span(),
            progress: p.progress(at),
            description: p.description.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ChannelDto {
    pub stream_id: i64,
    pub name: String,
    pub num: i64,
    pub icon: String,
    pub group_id: String,
    pub now: Option<ProgrammeDto>,
    pub next: Option<ProgrammeDto>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LiveGroupDto {
    pub id: String,
    pub name: String,
    pub count: u32,
    pub logos: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LiveDto {
    pub favourites: Vec<ChannelDto>,
    pub groups: Vec<LiveGroupDto>,
    pub epg_synced: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LiveGroupDetailDto {
    pub id: String,
    pub name: String,
    pub channels: Vec<ChannelDto>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SubtitleDto {
    pub index: i64,
    pub lang: String,
    pub title: String,
    pub url: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct PlayDto {
    pub url: String,
    pub fallback_url: Option<String>,
    pub live: bool,
    pub title: String,
    pub fileinfo: String,
    pub resume_secs: i64,
    pub duration_secs: i64,
    pub play_session_id: String,
    pub item: ItemRefDto,
    pub subtitles: Vec<SubtitleDto>,
    pub can_find_subtitles: bool,
    /// The active profile's preferred default subtitle language (`"en"` or `"tr"`); `None` for live TV.
    pub default_subtitle_lang: Option<String>,
    /// The active profile's Up-next autoplay setting; always false for live and movies.
    pub autoplay: bool,
    /// The episode after this one (episodes only); `None` at the end of a show.
    pub next: Option<NextDto>,
}

/// The episode that autoplay would start next.
#[derive(Clone, Debug, Serialize)]
pub struct NextDto {
    pub item: ItemRefDto,
    /// Episode title (may be empty).
    pub title: String,
    /// `"S2 · E5"`.
    pub label: String,
    pub show_title: String,
    /// `/api/art/{token}` URL, `None` when no thumb is known.
    pub thumb: Option<String>,
}

/// `"S2 · E5"`.
pub fn episode_label(season: i32, episode: i32) -> String {
    format!("S{season} · E{episode}")
}

/// A household profile. PIN hashes are never sent.
#[derive(Clone, Debug, Serialize)]
pub struct ProfileDto {
    pub id: i64,
    pub name: String,
    /// Index into the 8-colour avatar palette.
    pub color: u8,
    pub has_pin: bool,
    pub autoplay: bool,
    /// Default subtitle language (`"en"` or `"tr"`).
    pub subtitle_lang: String,
}

impl From<&dm::Profile> for ProfileDto {
    fn from(p: &dm::Profile) -> Self {
        Self {
            id: p.id.0,
            name: p.name.clone(),
            color: p.color,
            has_pin: p.has_pin,
            autoplay: p.autoplay,
            subtitle_lang: p.subtitle_lang.as_str().to_string(),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct CreateProfileReq {
    pub name: String,
    /// Palette index (taken modulo 8); the next palette colour when missing.
    #[serde(default)]
    pub color: Option<i64>,
    /// Default subtitle language (`"en"` or `"tr"`); defaults to `"en"`.
    #[serde(default)]
    pub subtitle_lang: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpdateProfileReq {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub color: Option<i64>,
    #[serde(default)]
    pub autoplay: Option<bool>,
    #[serde(default)]
    pub subtitle_lang: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SetPinReq {
    /// The current PIN; required when the profile has one.
    #[serde(default)]
    pub current: Option<String>,
    /// New 4-digit PIN, or `""` to remove it.
    pub pin: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UnlockReq {
    pub pin: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct FindSubtitlesResp {
    /// "found" | "not_found" | "unavailable" | "error"
    pub status: String,
    pub message: String,
    pub added: Vec<SubtitleDto>,
    pub subtitles: Vec<SubtitleDto>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SyncSubtitleReq {
    /// Internal subtitle URL (`/stream/jf/.../sub/...`, `/stream/sub/...`, or `/stream/sub-synced/...`).
    pub url: String,
    /// Current playback position in seconds, used to centre the audio analysis window.
    #[serde(default)]
    pub position_secs: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SyncSubtitleResp {
    /// "synced" | "already_synced" | "unavailable" | "error"
    pub status: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub offset_secs: f64,
    pub scale: f64,
    pub confidence: f32,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProgressReq {
    pub source: String,
    pub kind: String,
    pub id: String,
    #[serde(default)]
    pub position_secs: f64,
    #[serde(default)]
    pub duration_secs: f64,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub event: String,
    #[serde(default)]
    pub play_session_id: String,
    /// Autoplay is moving on to the next episode: mark this one finished whatever the
    /// position (after recording it).
    #[serde(default)]
    pub finished: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct WatchedReq {
    pub source: String,
    pub kind: String,
    pub id: String,
    pub watched: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct MyListReq {
    pub source: String,
    pub kind: String,
    pub id: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct OkDto {
    pub ok: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct MyListResDto {
    pub in_my_list: bool,
}
