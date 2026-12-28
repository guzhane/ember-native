//! OpenSubtitles v3 (Stremio addon) subtitle search and SRT-to-VTT conversion.

use super::{send_json, Result};
use serde::Deserialize;
use std::collections::HashSet;

const SERVICE: &str = "opensubtitles";
const DEFAULT_BASE: &str = "https://opensubtitles-v3.strem.io";

/// A subtitle track returned by OpenSubtitles v3.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSubtitle {
    /// ISO 639-1 code (e.g. "en", "tr").
    pub lang: String,
    /// Human-readable label (e.g. "English", "Turkish").
    pub title: String,
    /// Direct UTF-8 .srt download URL.
    pub url: String,
}

/// Client for the OpenSubtitles v3 Stremio addon API.
#[derive(Clone)]
pub struct OpenSubtitles {
    http: reqwest::Client,
    base: String,
}

#[derive(Deserialize)]
struct SubtitlesResponse {
    #[serde(default)]
    subtitles: Vec<RawSubtitle>,
}

#[derive(Deserialize)]
struct RawSubtitle {
    #[serde(default)]
    lang: String,
    #[serde(default)]
    url: String,
}

impl OpenSubtitles {
    /// Creates a client using the default OpenSubtitles v3 endpoint.
    pub fn new(http: reqwest::Client) -> Self {
        Self::with_base(http, DEFAULT_BASE)
    }

    /// Creates a client with a custom base URL (trailing slashes are trimmed).
    pub fn with_base(http: reqwest::Client, base: impl Into<String>) -> Self {
        Self {
            http,
            base: base.into().trim_end_matches('/').to_string(),
        }
    }

    /// Searches for movie subtitles by IMDb ID (e.g. `"tt0133093"`).
    pub async fn search_movie(
        &self,
        imdb_id: &str,
        languages: &[String],
    ) -> Result<Vec<RemoteSubtitle>> {
        let url = format!("{}/subtitles/movie/{imdb_id}.json", self.base);
        self.search(url, languages).await
    }

    /// Searches for episode subtitles by show IMDb ID, season, and episode number.
    pub async fn search_episode(
        &self,
        imdb_id: &str,
        season: i32,
        episode: i32,
        languages: &[String],
    ) -> Result<Vec<RemoteSubtitle>> {
        let url = format!(
            "{}/subtitles/series/{imdb_id}:{season}:{episode}.json",
            self.base
        );
        self.search(url, languages).await
    }

    async fn search(&self, url: String, languages: &[String]) -> Result<Vec<RemoteSubtitle>> {
        let resp: SubtitlesResponse = send_json(SERVICE, self.http.get(url)).await?;
        Ok(match_subtitles(&resp.subtitles, languages))
    }
}

fn language_info(code: &str) -> (&'static [&'static str], Option<&'static str>) {
    match code {
        "en" => (&["eng"], Some("English")),
        "tr" => (&["tur"], Some("Turkish")),
        "de" => (&["deu", "ger"], Some("German")),
        "fr" => (&["fra", "fre"], Some("French")),
        "es" => (&["spa"], Some("Spanish")),
        "it" => (&["ita"], Some("Italian")),
        "pt" => (&["por"], Some("Portuguese")),
        "nl" => (&["nld", "dut"], Some("Dutch")),
        "ru" => (&["rus"], Some("Russian")),
        "ar" => (&["ara"], Some("Arabic")),
        _ => (&[], None),
    }
}

fn matches_language(sub_lang: &str, requested: &str) -> bool {
    let sub_lang = sub_lang.trim();
    let (aliases, _) = language_info(requested);
    if !aliases.is_empty() {
        return aliases
            .iter()
            .any(|alias| sub_lang.eq_ignore_ascii_case(alias));
    }
    requested.len() == 3 && sub_lang.eq_ignore_ascii_case(requested)
}

fn language_title(code: &str) -> String {
    let (_, title) = language_info(code);
    match title {
        Some(name) => name.to_string(),
        None => code.to_ascii_uppercase(),
    }
}

const MAX_PER_LANGUAGE: usize = 3;

fn match_subtitles(raw: &[RawSubtitle], languages: &[String]) -> Vec<RemoteSubtitle> {
    let mut requested: Vec<String> = languages
        .iter()
        .map(|l| l.trim().to_ascii_lowercase())
        .filter(|l| !l.is_empty())
        .collect();
    if requested.is_empty() {
        requested = vec!["en".to_string(), "tr".to_string()];
    }

    let mut seen_urls = HashSet::new();
    let mut out = Vec::new();
    for lang in requested {
        let mut matches = Vec::new();
        for sub in raw {
            let url = sub.url.trim();
            if url.is_empty() || seen_urls.contains(url) {
                continue;
            }
            if matches_language(&sub.lang, &lang) {
                seen_urls.insert(url.to_string());
                matches.push(url.to_string());
                if matches.len() >= MAX_PER_LANGUAGE {
                    break;
                }
            }
        }
        let base_title = language_title(&lang);
        let multi = matches.len() > 1;
        for (i, url) in matches.into_iter().enumerate() {
            let title = if multi {
                format!("{base_title} #{}", i + 1)
            } else {
                base_title.clone()
            };
            out.push(RemoteSubtitle {
                title,
                lang: lang.clone(),
                url,
            });
        }
    }
    out
}

/// Converts an SRT subtitle payload to WebVTT.
pub fn srt_to_vtt(srt: &str) -> String {
    let stripped = srt.strip_prefix('\u{feff}').unwrap_or(srt);
    let normalized = stripped.replace("\r\n", "\n").replace('\r', "\n");
    if normalized.starts_with("WEBVTT") {
        return normalized;
    }

    let mut out = String::with_capacity(normalized.len() + 8);
    out.push_str("WEBVTT\n\n");
    for (i, line) in normalized.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if line.contains("-->") {
            out.push_str(&line.replace(',', "."));
        } else {
            out.push_str(line);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srt_to_vtt_handles_bom_crlf_and_multi_cue() {
        let srt = "\u{feff}1\r\n00:00:01,250 --> 00:00:04,500\r\nHello, world!\r\n\r\n2\r00:00:05,000 --> 00:00:07,125\rSecond line, here.\r\n";
        let expected = "WEBVTT\n\n1\n00:00:01.250 --> 00:00:04.500\nHello, world!\n\n2\n00:00:05.000 --> 00:00:07.125\nSecond line, here.\n";
        assert_eq!(srt_to_vtt(srt), expected);
    }

    #[test]
    fn srt_to_vtt_preserves_existing_vtt() {
        let vtt = "\u{feff}WEBVTT\r\n\r\n00:00:01.000 --> 00:00:02.000\r\nAlready VTT\r\n";
        assert_eq!(
            srt_to_vtt(vtt),
            "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nAlready VTT\n"
        );
    }

    #[test]
    fn language_mapping_and_dedupe() {
        let raw = vec![
            RawSubtitle {
                lang: "fre".into(),
                url: "https://example.com/fr.srt".into(),
            },
            RawSubtitle {
                lang: "ger".into(),
                url: "https://example.com/de.srt".into(),
            },
            RawSubtitle {
                lang: "tur".into(),
                url: "https://example.com/tr1.srt".into(),
            },
            RawSubtitle {
                lang: "tur".into(),
                url: "https://example.com/tr2.srt".into(),
            },
            RawSubtitle {
                lang: "eng".into(),
                url: "".into(),
            },
            RawSubtitle {
                lang: "eng".into(),
                url: "https://example.com/en.srt".into(),
            },
            RawSubtitle {
                lang: "jpn".into(),
                url: "https://example.com/jpn.srt".into(),
            },
        ];

        // Default languages when empty: ["en", "tr"] — returns up to 3 per language
        let default_res = match_subtitles(&raw, &[]);
        assert_eq!(
            default_res,
            vec![
                RemoteSubtitle {
                    lang: "en".into(),
                    title: "English".into(),
                    url: "https://example.com/en.srt".into(),
                },
                RemoteSubtitle {
                    lang: "tr".into(),
                    title: "Turkish #1".into(),
                    url: "https://example.com/tr1.srt".into(),
                },
                RemoteSubtitle {
                    lang: "tr".into(),
                    title: "Turkish #2".into(),
                    url: "https://example.com/tr2.srt".into(),
                },
            ]
        );

        // Aliases + 3-letter exact match + fallback title
        let custom = match_subtitles(
            &raw,
            &["de".into(), "fr".into(), "jpn".into()],
        );
        assert_eq!(
            custom,
            vec![
                RemoteSubtitle {
                    lang: "de".into(),
                    title: "German".into(),
                    url: "https://example.com/de.srt".into(),
                },
                RemoteSubtitle {
                    lang: "fr".into(),
                    title: "French".into(),
                    url: "https://example.com/fr.srt".into(),
                },
                RemoteSubtitle {
                    lang: "jpn".into(),
                    title: "JPN".into(),
                    url: "https://example.com/jpn.srt".into(),
                },
            ]
        );
    }
}
