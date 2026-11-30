//! Player state as a plain struct, kept current from mpv property-change events (no polling).
//!
//! `time-pos` and `demuxer-cache-duration` are observed as integers: mpv only notifies when the
//! observed value changes, so the app wakes once per second for the clock instead of once per
//! video frame. [`crate::Player::time_pos_precise`] reads the exact value on demand.

use crate::mask::mask_secrets;
use crate::node::Node;
use crate::tracks::{audio_description, parse_track_list, Track, TrackKind};

/// The observed properties. Ids are `index + 1` (0 is reserved for "no reply wanted").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prop {
    TimePos,
    Duration,
    Pause,
    EofReached,
    IdleActive,
    PausedForCache,
    CacheBufferingState,
    CacheDuration,
    Volume,
    Mute,
    Aid,
    Sid,
    Chapter,
    Chapters,
    MediaTitle,
    VideoParams,
    HwdecCurrent,
    TrackList,
    Seekable,
}

pub(crate) enum Fmt {
    Flag,
    Int,
    Double,
    Str,
    Node,
}

pub(crate) const OBSERVED: [(Prop, &str, Fmt); 19] = [
    (Prop::TimePos, "time-pos", Fmt::Int),
    (Prop::Duration, "duration", Fmt::Double),
    (Prop::Pause, "pause", Fmt::Flag),
    (Prop::EofReached, "eof-reached", Fmt::Flag),
    (Prop::IdleActive, "idle-active", Fmt::Flag),
    (Prop::PausedForCache, "paused-for-cache", Fmt::Flag),
    (Prop::CacheBufferingState, "cache-buffering-state", Fmt::Int),
    (Prop::CacheDuration, "demuxer-cache-duration", Fmt::Int),
    (Prop::Volume, "volume", Fmt::Double),
    (Prop::Mute, "mute", Fmt::Flag),
    (Prop::Aid, "aid", Fmt::Str),
    (Prop::Sid, "sid", Fmt::Str),
    (Prop::Chapter, "chapter", Fmt::Int),
    (Prop::Chapters, "chapters", Fmt::Int),
    (Prop::MediaTitle, "media-title", Fmt::Str),
    (Prop::VideoParams, "video-params", Fmt::Node),
    (Prop::HwdecCurrent, "hwdec-current", Fmt::Str),
    (Prop::TrackList, "track-list", Fmt::Node),
    (Prop::Seekable, "seekable", Fmt::Flag),
];

/// HDR transfer function of the decoded video.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hdr {
    /// SMPTE ST 2084 (PQ): HDR10 / HDR10+ / Dolby Vision base layers.
    Pq,
    Hlg,
}

/// Decoded video format (mpv `video-params`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VideoParams {
    pub width: u32,
    pub height: u32,
    pub pixel_format: Option<String>,
    pub hw_pixel_format: Option<String>,
    pub primaries: Option<String>,
    pub gamma: Option<String>,
}

impl VideoParams {
    fn from_node(n: &Node) -> Option<VideoParams> {
        let s = |k: &str| n.get(k).and_then(Node::as_str).map(str::to_string);
        Some(VideoParams {
            width: n.get("w")?.as_i64()? as u32,
            height: n.get("h")?.as_i64()? as u32,
            pixel_format: s("pixelformat"),
            hw_pixel_format: s("hw-pixelformat"),
            primaries: s("primaries"),
            gamma: s("gamma"),
        })
    }

    pub fn hdr(&self) -> Option<Hdr> {
        match self.gamma.as_deref()? {
            "pq" => Some(Hdr::Pq),
            "hlg" => Some(Hdr::Hlg),
            _ => None,
        }
    }
}

/// Everything the OSD, pickers and Info badge need, updated from property events.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// Playback position, whole seconds (see module docs).
    pub time_pos: Option<f64>,
    pub duration: Option<f64>,
    pub paused: bool,
    pub eof_reached: bool,
    /// No file loaded (before the first load, after stop or a final EOF).
    pub idle: bool,
    pub seekable: bool,
    /// Playback is stalled waiting for the network.
    pub buffering: bool,
    /// Cache fill percentage while buffering (0..=100).
    pub cache_percent: Option<i64>,
    /// Seconds of media buffered ahead, whole seconds.
    pub cache_duration: Option<f64>,
    pub volume: f64,
    pub muted: bool,
    pub aid: Option<i64>,
    pub sid: Option<i64>,
    pub chapter: Option<i64>,
    pub chapters: i64,
    /// Title tag or file name; credentials masked.
    pub media_title: Option<String>,
    pub video_params: Option<VideoParams>,
    /// Active hardware decoder (`v4l2request`, `vaapi`...); `None` = software decode.
    pub hwdec: Option<String>,
    pub tracks: Vec<Track>,
}

impl Snapshot {
    pub(crate) fn apply(&mut self, prop: Prop, v: Option<Node>) {
        let f = || v.as_ref().and_then(Node::as_f64);
        let b = || v.as_ref().and_then(Node::as_bool).unwrap_or(false);
        let i = || v.as_ref().and_then(Node::as_i64);
        let s = || v.as_ref().and_then(Node::as_str).map(str::to_string);
        match prop {
            Prop::TimePos => self.time_pos = f(),
            Prop::Duration => self.duration = f(),
            Prop::Pause => self.paused = b(),
            Prop::EofReached => self.eof_reached = b(),
            Prop::IdleActive => self.idle = b(),
            Prop::PausedForCache => self.buffering = b(),
            Prop::CacheBufferingState => self.cache_percent = i(),
            Prop::CacheDuration => self.cache_duration = f(),
            Prop::Volume => self.volume = f().unwrap_or(0.0),
            Prop::Mute => self.muted = b(),
            // "no"/"auto" parse to None.
            Prop::Aid => self.aid = s().and_then(|s| s.parse().ok()),
            Prop::Sid => self.sid = s().and_then(|s| s.parse().ok()),
            Prop::Chapter => self.chapter = i().filter(|c| *c >= 0),
            Prop::Chapters => self.chapters = i().unwrap_or(0),
            Prop::MediaTitle => self.media_title = s().map(|t| mask_secrets(&t)),
            Prop::VideoParams => self.video_params = v.as_ref().and_then(VideoParams::from_node),
            Prop::HwdecCurrent => self.hwdec = s().filter(|h| !h.is_empty() && h != "no"),
            Prop::TrackList => self.tracks = v.as_ref().map(parse_track_list).unwrap_or_default(),
            Prop::Seekable => self.seekable = b(),
        }
    }

    pub fn audio_tracks(&self) -> impl Iterator<Item = &Track> {
        self.tracks.iter().filter(|t| t.kind == TrackKind::Audio)
    }

    pub fn sub_tracks(&self) -> impl Iterator<Item = &Track> {
        self.tracks.iter().filter(|t| t.kind == TrackKind::Sub)
    }

    pub fn selected(&self, kind: TrackKind) -> Option<&Track> {
        self.tracks.iter().find(|t| t.kind == kind && t.selected)
    }

    /// `1080p`, `4K HDR`, ... from the decoded size, else the container's.
    pub fn video_label(&self) -> Option<String> {
        let (w, h, hdr) = match &self.video_params {
            Some(p) => (p.width, p.height, p.hdr()),
            None => {
                let t = self.selected(TrackKind::Video)?;
                (t.width?, t.height?, None)
            }
        };
        let res = resolution_label(w, h);
        Some(match hdr {
            Some(Hdr::Pq) => format!("{res} HDR"),
            Some(Hdr::Hlg) => format!("{res} HLG"),
            None => res.to_string(),
        })
    }

    /// The OSD/Info fileinfo badge: `1080p · Dolby Digital 5.1`.
    pub fn fileinfo(&self) -> Option<String> {
        let audio = self.selected(TrackKind::Audio).and_then(|t| {
            audio_description(t.codec.as_deref(), t.codec_profile.as_deref(), t.channels)
        });
        match (self.video_label(), audio) {
            (Some(v), Some(a)) => Some(format!("{v} · {a}")),
            (v, a) => v.or(a),
        }
    }
}

/// Classifies by width first so scope films (1920×800) still count as 1080p.
pub fn resolution_label(w: u32, h: u32) -> &'static str {
    if w >= 3200 || h >= 1800 {
        "4K"
    } else if w >= 1800 || h >= 1000 {
        "1080p"
    } else if w >= 1200 || h >= 700 {
        "720p"
    } else {
        "SD"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badge() {
        let mut s = Snapshot::default();
        assert_eq!(s.fileinfo(), None);
        s.apply(
            Prop::VideoParams,
            Some(Node::Map(vec![
                ("w".into(), Node::Int(3840)),
                ("h".into(), Node::Int(1600)),
                ("gamma".into(), Node::String("pq".into())),
            ])),
        );
        s.apply(
            Prop::TrackList,
            Some(Node::Array(vec![Node::Map(vec![
                ("id".into(), Node::Int(1)),
                ("type".into(), Node::String("audio".into())),
                ("codec".into(), Node::String("eac3".into())),
                ("demux-channel-count".into(), Node::Int(6)),
                ("selected".into(), Node::Flag(true)),
            ])])),
        );
        assert_eq!(
            s.fileinfo().as_deref(),
            Some("4K HDR · Dolby Digital Plus 5.1")
        );
        assert_eq!(resolution_label(1920, 800), "1080p");
        assert_eq!(resolution_label(1280, 720), "720p");
        assert_eq!(resolution_label(720, 576), "SD");
    }

    #[test]
    fn track_ids() {
        let mut s = Snapshot::default();
        s.apply(Prop::Aid, Some(Node::String("2".into())));
        s.apply(Prop::Sid, Some(Node::String("no".into())));
        assert_eq!((s.aid, s.sid), (Some(2), None));
        s.apply(Prop::Aid, None);
        assert_eq!(s.aid, None);
    }
}
