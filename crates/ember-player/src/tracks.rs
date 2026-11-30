//! Track list (mpv `track-list`) parsed into plain structs for the Audio/Subtitle pickers.

use crate::mask::mask_secrets;
use crate::node::Node;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    Video,
    Audio,
    Sub,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// mpv track id, per kind (`aid`/`sid`/`vid` values).
    pub id: i64,
    pub kind: TrackKind,
    /// ISO 639 language as tagged in the file (`eng`, `ger`, `en`...).
    pub lang: Option<String>,
    pub title: Option<String>,
    /// FFmpeg codec name (`h264`, `hevc`, `ac3`, `eac3`, `truehd`, `subrip`, `ass`, `hdmv_pgs_subtitle`...).
    pub codec: Option<String>,
    /// Codec profile where FFmpeg reports one (`DTS-HD MA`, `Main 10`...).
    pub codec_profile: Option<String>,
    /// Audio channel count from the container.
    pub channels: Option<u32>,
    /// Video size from the container.
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub default: bool,
    pub forced: bool,
    pub selected: bool,
    pub external: bool,
    pub hearing_impaired: bool,
    /// External subtitle source, credentials masked.
    pub external_filename: Option<String>,
}

impl Track {
    fn from_node(n: &Node) -> Option<Track> {
        let kind = match n.get("type")?.as_str()? {
            "video" => TrackKind::Video,
            "audio" => TrackKind::Audio,
            "sub" => TrackKind::Sub,
            _ => return None,
        };
        let s = |k: &str| {
            n.get(k)
                .and_then(Node::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let b = |k: &str| n.get(k).and_then(Node::as_bool).unwrap_or(false);
        let u = |k: &str| {
            n.get(k)
                .and_then(Node::as_i64)
                .and_then(|v| u32::try_from(v).ok())
        };
        Some(Track {
            id: n.get("id")?.as_i64()?,
            kind,
            lang: s("lang"),
            title: s("title"),
            codec: s("codec"),
            codec_profile: s("codec-profile"),
            channels: u("demux-channel-count"),
            width: u("demux-w"),
            height: u("demux-h"),
            default: b("default"),
            forced: b("forced"),
            selected: b("selected"),
            external: b("external"),
            hearing_impaired: b("hearing-impaired"),
            external_filename: s("external-filename").map(|f| mask_secrets(&f)),
        })
    }

    /// Picker label: `English · Dolby Digital 5.1`, `German · Forced`, `Track 3`.
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(l) = self.lang.as_deref() {
            parts.push(
                language_name(l)
                    .map(str::to_string)
                    .unwrap_or_else(|| l.to_string()),
            );
        }
        if let Some(t) = &self.title {
            // Titles often repeat the language ("English"); skip exact repeats.
            if !parts.iter().any(|p| p.eq_ignore_ascii_case(t)) {
                parts.push(t.clone());
            }
        }
        match self.kind {
            TrackKind::Audio => {
                if let Some(c) = audio_description(
                    self.codec.as_deref(),
                    self.codec_profile.as_deref(),
                    self.channels,
                ) {
                    parts.push(c);
                }
            }
            TrackKind::Sub => {
                if self.forced {
                    parts.push("Forced".into());
                }
                if self.hearing_impaired {
                    parts.push("SDH".into());
                }
                if self.external {
                    parts.push("External".into());
                }
            }
            TrackKind::Video => {}
        }
        if parts.is_empty() {
            format!("Track {}", self.id)
        } else {
            parts.join(" · ")
        }
    }
}

/// Parses mpv's `track-list` node.
pub fn parse_track_list(n: &Node) -> Vec<Track> {
    n.as_array().iter().filter_map(Track::from_node).collect()
}

/// `Dolby Digital 5.1`, `DTS-HD MA 7.1`, `AAC Stereo`; `None` when the codec is unknown.
pub fn audio_description(
    codec: Option<&str>,
    profile: Option<&str>,
    channels: Option<u32>,
) -> Option<String> {
    let name = match codec? {
        "ac3" => "Dolby Digital".to_string(),
        "eac3" => "Dolby Digital Plus".to_string(),
        "truehd" => "Dolby TrueHD".to_string(),
        "mlp" => "MLP".to_string(),
        "dts" => match profile {
            Some(p) if p.starts_with("DTS-HD") || p.starts_with("DTS:X") => p.to_string(),
            _ => "DTS".to_string(),
        },
        "aac" => "AAC".to_string(),
        "opus" => "Opus".to_string(),
        "flac" => "FLAC".to_string(),
        "mp3" => "MP3".to_string(),
        "mp2" => "MP2".to_string(),
        "vorbis" => "Vorbis".to_string(),
        "alac" => "ALAC".to_string(),
        c if c.starts_with("pcm_") => "PCM".to_string(),
        c => c.to_uppercase(),
    };
    Some(match channels.and_then(channel_name) {
        Some(ch) => format!("{name} {ch}"),
        None => name,
    })
}

fn channel_name(n: u32) -> Option<&'static str> {
    Some(match n {
        1 => "Mono",
        2 => "Stereo",
        3 => "2.1",
        6 => "5.1",
        7 => "6.1",
        8 => "7.1",
        _ => return None,
    })
}

/// English name for the common ISO 639-1/-2 codes found in media files.
pub fn language_name(code: &str) -> Option<&'static str> {
    Some(match code.to_ascii_lowercase().as_str() {
        "en" | "eng" => "English",
        "de" | "ger" | "deu" => "German",
        "fr" | "fre" | "fra" => "French",
        "es" | "spa" => "Spanish",
        "it" | "ita" => "Italian",
        "pt" | "por" => "Portuguese",
        "nl" | "dut" | "nld" => "Dutch",
        "tr" | "tur" => "Turkish",
        "ru" | "rus" => "Russian",
        "pl" | "pol" => "Polish",
        "sv" | "swe" => "Swedish",
        "da" | "dan" => "Danish",
        "no" | "nor" | "nob" => "Norwegian",
        "fi" | "fin" => "Finnish",
        "ja" | "jpn" => "Japanese",
        "ko" | "kor" => "Korean",
        "zh" | "chi" | "zho" => "Chinese",
        "ar" | "ara" => "Arabic",
        "el" | "gre" | "ell" => "Greek",
        "he" | "heb" => "Hebrew",
        "hi" | "hin" => "Hindi",
        "und" => "Unknown",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(kind: &str, extra: Vec<(&str, Node)>) -> Node {
        let mut m = vec![
            ("id".to_string(), Node::Int(2)),
            ("type".to_string(), Node::String(kind.into())),
        ];
        m.extend(extra.into_iter().map(|(k, v)| (k.to_string(), v)));
        Node::Map(m)
    }

    #[test]
    fn parses_and_labels() {
        let list = Node::Array(vec![
            track(
                "audio",
                vec![
                    ("lang", Node::String("ger".into())),
                    ("codec", Node::String("ac3".into())),
                    ("demux-channel-count", Node::Int(6)),
                    ("selected", Node::Flag(true)),
                ],
            ),
            track(
                "sub",
                vec![
                    ("lang", Node::String("eng".into())),
                    ("title", Node::String("English".into())),
                    ("forced", Node::Flag(true)),
                    ("external", Node::Flag(true)),
                    (
                        "external-filename",
                        Node::String("http://h/movie/u/p/1.srt".into()),
                    ),
                ],
            ),
            track("weird", vec![]),
        ]);
        let t = parse_track_list(&list);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].label(), "German · Dolby Digital 5.1");
        assert!(t[0].selected);
        assert_eq!(t[1].label(), "English · Forced · External");
        assert_eq!(
            t[1].external_filename.as_deref(),
            Some("http://h/movie/***/***/1.srt")
        );
    }

    #[test]
    fn audio_names() {
        assert_eq!(
            audio_description(Some("dts"), Some("DTS-HD MA"), Some(8)).unwrap(),
            "DTS-HD MA 7.1"
        );
        assert_eq!(
            audio_description(Some("eac3"), None, Some(6)).unwrap(),
            "Dolby Digital Plus 5.1"
        );
        assert_eq!(
            audio_description(Some("aac"), None, Some(2)).unwrap(),
            "AAC Stereo"
        );
        assert_eq!(audio_description(None, None, Some(2)), None);
    }
}
