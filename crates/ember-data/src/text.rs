//! Title and metadata normalisation, ported from the Ember nightly job (`embercommon.py`,
//! `trexindex.py`, `ember_nightly.py`) so matching across Jellyfin, Trex and Trakt behaves exactly
//! as it did under Kodi.

use regex_lite::Regex;
use std::sync::{OnceLock, RwLock};
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

macro_rules! re {
    ($s:expr) => {{
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new($s).unwrap())
    }};
}

/// Characters NFKD does not decompose into ASCII (Turkish dotless i, ß, ø …).
fn fold_char(c: char, out: &mut String) {
    match c {
        'ı' | 'İ' => out.push('i'),
        'ß' => out.push_str("ss"),
        'ø' | 'Ø' => out.push('o'),
        'æ' | 'Æ' => out.push_str("ae"),
        'ł' | 'Ł' => out.push('l'),
        'đ' => out.push('d'),
        'œ' => out.push_str("oe"),
        '\u{2019}' | '\'' | '`' => {}
        _ => out.push(c),
    }
}

/// Lowercase, diacritics stripped, `&` spelled out, punctuation collapsed to single spaces.
/// The search index stores this form and queries are normalised the same way.
pub fn norm(s: &str) -> String {
    let mut folded = String::with_capacity(s.len());
    for c in s.chars() {
        fold_char(c, &mut folded);
    }
    let mut out = String::with_capacity(folded.len());
    let mut space = false;
    for c in folded
        .nfkd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
    {
        let mapped: &str = match c {
            '&' => " and ",
            c if c.is_ascii_alphanumeric() => {
                if space && !out.is_empty() {
                    out.push(' ');
                }
                space = false;
                out.push(c);
                continue;
            }
            _ => " ",
        };
        if mapped == " and " {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str("and");
            space = true;
        } else {
            space = true;
        }
    }
    out
}

/// Looser key for cross-source title matching: [`norm`] without a leading article.
pub fn match_key(title: &str) -> String {
    let n = norm(title);
    for art in ["the ", "a ", "an "] {
        if let Some(rest) = n.strip_prefix(art) {
            return rest.to_string();
        }
    }
    n
}

/// Regex for the configured VOD category/title language prefix (`EN` matches `|EN| ` and
/// `EN - `), or `None` when the prefix is blank.
pub fn prefix_re(prefix: &str) -> Option<Regex> {
    let parts: Vec<&str> = prefix
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }
    let alnum = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric());
    let alts: Vec<String> = parts
        .into_iter()
        .map(|p| {
            let esc = regex_lite::escape(p);
            if alnum(p) {
                format!(r"(?:\|?{esc}\|\s*|{esc}\s*-\s*)")
            } else {
                let bare = p.trim_matches(|c| "|[]():- ".contains(c)).trim();
                if alnum(bare) && bare != p {
                    format!(r"(?:{esc}\s*(?:-\s*)?|{}\s*-\s*)", regex_lite::escape(bare))
                } else {
                    format!(r"{esc}\s*")
                }
            }
        })
        .collect();
    let pat = format!(r"^(?:{})", alts.join("|"));
    Regex::new(&pat).ok()
}

fn strip_prefix_once(s: &str, rx: Option<&Regex>) -> String {
    match rx {
        Some(rx) => rx.replace(s, "").trim().to_string(),
        None => s.to_string(),
    }
}

fn title_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut start = true;
    for c in s.chars() {
        if c.is_alphabetic() {
            if start {
                out.extend(c.to_uppercase());
            } else {
                out.extend(c.to_lowercase());
            }
            start = false;
        } else {
            out.push(c);
            start = true;
        }
    }
    out
}

/// Provider category name without the language prefix; all-caps labels become Title Case.
pub fn cat_name(raw: &str, rx: Option<&Regex>) -> String {
    let s = raw.trim();
    if rx.is_none() {
        return s.to_string();
    }
    let label = strip_prefix_once(s, rx);
    let has_lower = label.chars().any(|c| c.is_lowercase());
    let has_upper = label.chars().any(|c| c.is_uppercase());
    let label = if has_upper && !has_lower {
        title_case(&label)
    } else {
        label
    };
    if label.is_empty() {
        s.to_string()
    } else {
        label
    }
}

/// Provider name with only the language prefix removed (`EN - The Matrix (1999)` → `The Matrix (1999)`).
pub fn clean(name: &str, rx: Option<&Regex>) -> String {
    strip_prefix_once(name.trim(), rx)
}

fn tags() -> &'static Regex {
    re!(r"(?i)^(?:(?:SD/CAM|HDCAM|CAM|SD|HD|FHD|UHD|4K|D\+|NF|18\+|\d{1,2})\s*-\s*)+")
}

/// True for CAM / HDCAM copies (ranked last, never shown in Spotlight).
pub fn is_cam(name: &str) -> bool {
    re!(r"(?i)(SD/CAM|HDCAM|\bCAM\b)").is_match(name)
}

/// Display title of a provider name: language prefix, quality tags and `(year)…` suffix removed.
pub fn title_of(name: &str, rx: Option<&Regex>) -> String {
    let base = clean(name, rx);
    let mut t = tags().replace(&base, "").into_owned();
    if let Some(rx) = rx {
        let num = re!(r"^\d{1,2}\s+");
        let after_num = num.find(&t).map(|m| m.end());
        t = match after_num {
            Some(end) if rx.is_match(&t[end..]) => rx.replace(&t[end..], "").trim().to_string(),
            _ => rx.replace(&t, "").trim().to_string(),
        };
        t = tags().replace(&t, "").into_owned();
    }
    let t = re!(r"\s*\(\d{4}[^)]*\).*$")
        .replace(&t, "")
        .trim()
        .to_string();
    if t.is_empty() {
        base
    } else {
        t
    }
}

/// First plausible year in `(1999)` form, or a leading `1999…` (release dates).
pub fn year_of(texts: &[&str]) -> Option<i32> {
    for t in texts {
        let cap = re!(r"\((\d{4})\)")
            .captures(t)
            .or_else(|| re!(r"^(\d{4})").captures(t));
        if let Some(y) = cap.and_then(|c| c[1].parse::<i32>().ok()) {
            if y > 1900 && y < 2100 {
                return Some(y);
            }
        }
    }
    None
}

/// Provider TMDb id as text, or `None` for missing/placeholder values: a shared placeholder
/// would merge unrelated titles into one dedupe key.
pub fn tmdb_id(v: &serde_json::Value) -> Option<String> {
    let s = match v {
        serde_json::Value::String(s) => s.trim().to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        _ => return None,
    };
    if s.is_empty() || s == "0" || s == "None" {
        None
    } else {
        Some(s)
    }
}

/// Rewrites a TMDb image link to `size` (`w185` for walls, `w342` posters, `w1280` backdrops).
/// The provider's TMDb mirror is mapped back to TMDb, its dead hosts yield an empty string, and
/// any other URL is returned unchanged.
pub fn tmdb_size(url: &str, size: &str) -> String {
    // Regex-free fast path: this runs for every card on every search page, and regex-lite
    // made it the biggest cost of a 64-card page on the Pi.
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    let Some(rest) = rest else {
        return url.to_string();
    };
    let host_port = &rest[..rest.find('/').unwrap_or(rest.len())];
    let bare_host = host_port.split(':').next().unwrap_or(host_port);
    {
        let hosts = PROVIDER_IMAGE_HOSTS.read().unwrap_or_else(|e| e.into_inner());
        let mirror = host_matches(bare_host, &hosts.0);
        let dead = host_matches(bare_host, &hosts.1);
        if mirror || dead {
            return tmdb_size_provider(url, size, mirror, dead);
        }
    }
    let Some(at) = url.find("/t/p/") else {
        return url.to_string();
    };
    let seg_start = at + "/t/p/".len();
    let Some(seg_len) = url[seg_start..].find('/') else {
        return url.to_string();
    };
    let tail = &url[seg_start + seg_len..];
    let host = &rest[..rest.find('/').unwrap_or(rest.len())];
    let tmdb_host = matches!(
        host,
        "image.tmdb.org" | "www.themoviedb.org" | "media.themoviedb.org"
    );
    if tmdb_host && url[..at].ends_with(host) {
        format!("https://image.tmdb.org/t/p/{size}{tail}")
    } else {
        format!("{}/t/p/{size}{tail}", &url[..at])
    }
}

/// The provider's own image hosts (from config, see [`set_provider_image_hosts`]): mirror
/// hosts serve TMDb images under their TMDb id and map back to TMDb; dead hosts map to "".
/// Kept out of the source because the hosts identify the provider.
static PROVIDER_IMAGE_HOSTS: RwLock<(Vec<String>, Vec<String>)> =
    RwLock::new((Vec::new(), Vec::new()));

/// Set the provider's image hosts: `mirror` (TMDb mirror) and `dead` (unreachable). Each entry
/// is a host, or a prefix ending in `.` (e.g. `10.0.0.`). Called by [`crate::config::Config::load`].
pub fn set_provider_image_hosts(mirror: &[String], dead: &[String]) {
    let mut hosts = PROVIDER_IMAGE_HOSTS.write().unwrap_or_else(|e| e.into_inner());
    *hosts = (mirror.to_vec(), dead.to_vec());
}

fn host_matches(host: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|p| {
        !p.is_empty() && (host == p || (p.ends_with('.') && host.starts_with(p.as_str())))
    })
}

fn tmdb_size_provider(url: &str, size: &str, mirror: bool, dead: bool) -> String {
    if mirror {
        let path = re!(
            r"^https?://[^/]+/images/(?:(?:movies|series)/+)?([A-Za-z0-9]{20,40})(?:_small|_big)?\.(jpg|png)$"
        );
        if let Some(c) = path.captures(url) {
            return format!("https://image.tmdb.org/t/p/{size}/{}.{}", &c[1], &c[2]);
        }
    }
    if dead {
        return String::new();
    }
    url.to_string()
}

/// Results-wall poster (the 191×287 card): TMDb `w185` is ~15 KB instead of 85–170 KB.
pub fn wall_poster(url: &str) -> String {
    tmdb_size(url, "w185")
}

/// Normalised channel name for logo/favourite matching: accents folded, a country prefix
/// (`TR:`, `UK |`) and quality/variant tags removed, punctuation and spaces dropped.
pub fn channel_key(name: &str) -> String {
    let s: String = name
        .replace('ı', "i")
        .nfkd()
        .filter(|c| c.is_ascii())
        .collect::<String>()
        .to_lowercase();
    let s = re!(r"^\s*[a-z]{2,3}\s*[:|]\s*").replace(&s, "");
    let s = re!(r"[\(\[][^\)\]]*[\)\]]").replace_all(&s, " ");
    let s = re!(
        r"\b(?:hd|sd|fhd|uhd|hq|4k|8k|hevc|h\.?265|h\.?264|1080p?|720p?|raw|backup|alt|test)\b"
    )
    .replace_all(&s, " ");
    s.chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

/// A provider channel name without its country tag (`TR| TRT 1 HD` → `TRT 1 HD`,
/// `TR|YABAN TV` → `YABAN TV`); the tag must touch the bar, as the old M3U builder had it, so
/// `TR | EKOL SPORTS` stays as it is.
pub fn strip_country(name: &str) -> &str {
    let t = name.trim();
    match t.find(['|', ':']) {
        Some(i) if (2..=3).contains(&i) && t[..i].chars().all(|c| c.is_ascii_uppercase()) => {
            t[i + 1..].trim_start()
        }
        _ => t,
    }
}

/// Provider separator rows such as `##### TR HABER #####` (not channels).
pub fn is_separator(name: &str) -> bool {
    let t = name.trim();
    t.starts_with("###") || t.ends_with("###")
}

/// `1h 27m` / `45m`; empty for zero.
pub fn fmt_runtime(minutes: i64) -> String {
    if minutes <= 0 {
        String::new()
    } else if minutes >= 60 {
        format!("{}h {}m", minutes / 60, minutes % 60)
    } else {
        format!("{minutes}m")
    }
}

/// Joins the non-empty parts with ` · ` (Ember's meta row separator).
pub fn meta_line(parts: &[&str]) -> String {
    parts
        .iter()
        .filter(|p| !p.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" · ")
}

/// First `n` distinct genres joined with `, `.
pub fn genres_str<S: AsRef<str>>(genres: &[S], n: usize) -> String {
    let mut out: Vec<&str> = Vec::new();
    for g in genres {
        let g = g.as_ref().trim();
        if !g.is_empty() && !out.contains(&g) {
            out.push(g);
        }
    }
    out.truncate(n);
    out.join(", ")
}

/// Unix seconds from an ISO 8601 UTC timestamp (`2024-05-01T12:34:56.1234567Z`, as Jellyfin and
/// Trakt send them). Offsets other than `Z` are honoured; `None` for anything unparsable.
pub fn parse_iso8601(s: &str) -> Option<i64> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !(b[10] == b'T' || b[10] == b' ') {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (
        n(0..4)?,
        n(5..7)?,
        n(8..10)?,
        n(11..13)?,
        n(14..16)?,
        n(17..19)?,
    );
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    // days from civil (Howard Hinnant)
    let yy = if mo <= 2 { y - 1 } else { y };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let mut t = days * 86400 + h * 3600 + mi * 60 + se;
    let rest = &s[19..];
    let tz = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    if let Some(off) = tz
        .strip_prefix('+')
        .map(|o| (1, o))
        .or_else(|| tz.strip_prefix('-').map(|o| (-1, o)))
    {
        let (sign, o) = off;
        let o = o.replace(':', "");
        let oh: i64 = o.get(0..2)?.parse().ok()?;
        let om: i64 = o.get(2..4).and_then(|m| m.parse().ok()).unwrap_or(0);
        t -= sign * (oh * 3600 + om * 60);
    }
    Some(t)
}

/// `(year, month, day)` of a day number since 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

// ---------------------------------------------------------------- file info

fn audio_name(codec: &str) -> &'static str {
    match codec {
        "eac3" | "eac3_ddp_atmos" => "Dolby Digital+",
        "ac3" => "Dolby Digital",
        "truehd" | "truehd_atmos" => "Dolby TrueHD",
        "dtshd_ma" | "dtshd_ma_x" | "dtshd_ma_x_imax" => "DTS-HD MA",
        "dtshd_hra" => "DTS-HD HRA",
        "dca" | "dts" => "DTS",
        "aac" => "AAC",
        "flac" => "FLAC",
        "opus" => "Opus",
        "mp3" => "MP3",
        c if c.starts_with("pcm") => "PCM",
        _ => "",
    }
}

fn hdr_name(hdr: &str) -> &'static str {
    match hdr {
        "hdr10" => "HDR10",
        "hdr10plus" => "HDR10+",
        "dolbyvision" => "Dolby Vision",
        "hlg" => "HLG",
        _ => "",
    }
}

/// Kodi's resolution classes (what Ember showed for library items).
pub fn res_class(w: i64, h: i64) -> &'static str {
    if w <= 0 || h <= 0 {
        return "";
    }
    for (mw, mh, name) in [
        (720, 480, "480p"),
        (768, 576, "576p"),
        (960, 544, "540p"),
        (1280, 962, "720p"),
        (1920, 1080, "1080p"),
        (4096, 2160, "4K"),
    ] {
        if w <= mw && h <= mh {
            return name;
        }
    }
    "8K"
}

/// Provider (ffprobe) streams are classed by width only.
pub fn res_width(w: i64) -> &'static str {
    match w {
        w if w <= 0 => "",
        w if w >= 3200 => "4K",
        w if w >= 1800 => "1080p",
        w if w >= 1200 => "720p",
        _ => "SD",
    }
}

/// `1080p · HDR10 · Dolby Digital+ 7.1`. Mono is omitted: Jellyfin reports 1 channel for some
/// multichannel E-AC-3.
pub fn fileinfo_line(res: &str, hdr: &str, codec: &str, channels: i64) -> String {
    let name = audio_name(&codec.to_lowercase());
    let ch = match channels {
        8 => "7.1",
        6 => "5.1",
        2 => "2.0",
        _ => "",
    };
    let audio = if name.is_empty() {
        String::new()
    } else {
        meta_line(&[name, ch]).replace(" · ", " ")
    };
    meta_line(&[res, hdr_name(&hdr.to_lowercase()), &audio])
}

fn as_i64(v: Option<&serde_json::Value>) -> i64 {
    match v {
        Some(serde_json::Value::Number(n)) => n.as_f64().unwrap_or(0.0) as i64,
        Some(serde_json::Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0) as i64,
        _ => 0,
    }
}

/// File info from an Xtream `get_vod_info` / episode `info` object (ffprobe-like `video` and
/// `audio` streams). Returns an empty string on anything unexpected.
pub fn fileinfo_probe(info: &serde_json::Value) -> String {
    let empty = serde_json::Map::new();
    let v = info
        .get("video")
        .and_then(|v| v.as_object())
        .unwrap_or(&empty);
    let a = info
        .get("audio")
        .and_then(|v| v.as_object())
        .unwrap_or(&empty);
    let s = |m: &serde_json::Map<String, serde_json::Value>, k: &str| {
        m.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_lowercase()
    };
    let mut hdr = match s(v, "color_transfer").as_str() {
        "smpte2084" => "hdr10",
        "arib-std-b67" => "hlg",
        _ => "",
    };
    if let Some(list) = v.get("side_data_list").and_then(|l| l.as_array()) {
        if list.iter().any(|d| {
            d.get("side_data_type")
                .and_then(|t| t.as_str())
                .is_some_and(|t| t.to_uppercase().contains("DOVI"))
        }) {
            hdr = "dolbyvision";
        }
    }
    let mut codec = s(a, "codec_name");
    if (codec == "dts" || codec == "dca") && s(a, "profile").to_uppercase().contains("MA") {
        codec = "dtshd_ma".into();
    }
    fileinfo_line(
        res_width(as_i64(v.get("width"))),
        hdr,
        &codec,
        as_i64(a.get("channels")),
    )
}

/// File info from Jellyfin `MediaStreams`: the widest video and the audio with most channels.
pub fn fileinfo_jellyfin(streams: &[serde_json::Value]) -> String {
    let typ = |s: &serde_json::Value| {
        s.get("Type")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string()
    };
    let v = streams
        .iter()
        .filter(|s| typ(s) == "Video")
        .max_by_key(|s| as_i64(s.get("Width")));
    let a =
        streams
            .iter()
            .filter(|s| typ(s) == "Audio")
            .fold(None::<&serde_json::Value>, |best, s| match best {
                Some(b) if as_i64(b.get("Channels")) >= as_i64(s.get("Channels")) => Some(b),
                _ => Some(s),
            });
    let (res, hdr) = match v {
        Some(v) => {
            let range = v
                .get("VideoRangeType")
                .or_else(|| v.get("VideoRange"))
                .and_then(|r| r.as_str())
                .unwrap_or("")
                .to_uppercase();
            let hdr = if range.starts_with("DOVI") {
                "dolbyvision"
            } else if range.starts_with("HDR10PLUS") || range == "HDR10+" {
                "hdr10plus"
            } else if range.starts_with("HDR10") || range == "HDR" {
                "hdr10"
            } else if range == "HLG" {
                "hlg"
            } else {
                ""
            };
            (
                res_class(as_i64(v.get("Width")), as_i64(v.get("Height"))),
                hdr,
            )
        }
        None => ("", ""),
    };
    let (codec, ch) = match a {
        Some(a) => {
            let mut c = a
                .get("Codec")
                .and_then(|c| c.as_str())
                .unwrap_or("")
                .to_lowercase();
            let profile = a
                .get("Profile")
                .and_then(|c| c.as_str())
                .unwrap_or("")
                .to_uppercase();
            if (c == "dts" || c == "dca") && profile.contains("MA") {
                c = "dtshd_ma".into();
            }
            (c, as_i64(a.get("Channels")))
        }
        None => (String::new(), 0),
    };
    fileinfo_line(res, hdr, &codec, ch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn norm_matches_python() {
        assert_eq!(norm("Amélie"), "amelie");
        assert_eq!(norm("Tom & Jerry"), "tom and jerry");
        assert_eq!(
            norm("  Spider-Man: No Way Home!! "),
            "spider man no way home"
        );
        assert_eq!(norm("Ölüm Işığı"), "olum isigi");
        assert_eq!(norm("Schindler’s List"), "schindlers list");
        assert_eq!(norm("Ærø Straße"), "aero strasse");
        assert_eq!(norm(""), "");
    }

    #[test]
    fn match_key_drops_article() {
        assert_eq!(match_key("The Matrix"), "matrix");
        assert_eq!(match_key("A Quiet Place"), "quiet place");
        assert_eq!(match_key("Theodore"), "theodore");
    }

    #[test]
    fn prefix_and_titles() {
        let en = prefix_re("EN");
        let pipe = prefix_re("|EN|");
        assert_eq!(cat_name("|EN| ACTION", en.as_ref()), "Action");
        assert_eq!(cat_name("EN - Drama", en.as_ref()), "Drama");
        assert_eq!(cat_name("|EN| NEW RELEASES", pipe.as_ref()), "New Releases");
        assert_eq!(
            clean("EN - The Matrix (1999)", en.as_ref()),
            "The Matrix (1999)"
        );
        assert_eq!(
            clean("|EN| The Matrix (1999)", en.as_ref()),
            "The Matrix (1999)"
        );
        assert_eq!(
            clean("EN - The Matrix (1999)", pipe.as_ref()),
            "The Matrix (1999)"
        );
        assert_eq!(
            title_of("01 EN - Star Wars (1977)", en.as_ref()),
            "Star Wars"
        );
        assert_eq!(title_of("4K - Generic Movie (2024)", None), "Generic Movie");
        assert_eq!(
            title_of("BMF - Black Mafia Family (2021)", None),
            "BMF - Black Mafia Family"
        );
        assert_eq!(title_of("HDCAM - New Film (2025) [x]", None), "New Film");
        assert!(prefix_re("  ").is_none());
    }

    #[test]
    fn years_and_cam() {
        assert_eq!(year_of(&["The Matrix (1999)"]), Some(1999));
        assert_eq!(year_of(&["No year", "2021-05-01"]), Some(2021));
        assert_eq!(year_of(&["(1800)"]), None);
        assert!(is_cam("New Film [HDCAM]"));
        assert!(is_cam("SD/CAM - x"));
        assert!(!is_cam("Camera Obscura"));
        assert_eq!(tmdb_id(&json!("0")), None);
        assert_eq!(tmdb_id(&json!(603)), Some("603".into()));
    }

    #[test]
    fn tmdb_rewrites() {
        set_provider_image_hosts(
            &["203.0.113.10".into()],
            &["203.0.113.".into(), "198.51.100.7".into()],
        );
        assert_eq!(
            wall_poster("https://image.tmdb.org/t/p/w600_and_h900_bestv2/abc.jpg"),
            "https://image.tmdb.org/t/p/w185/abc.jpg"
        );
        assert_eq!(
            tmdb_size("http://www.themoviedb.org/t/p/original/abc.jpg", "w342"),
            "https://image.tmdb.org/t/p/w342/abc.jpg"
        );
        assert_eq!(
            tmdb_size(
                "http://203.0.113.10:8080/images/movies/abcdefghijklmnopqrstuvwxyz_big.jpg",
                "w185"
            ),
            "https://image.tmdb.org/t/p/w185/abcdefghijklmnopqrstuvwxyz.jpg"
        );
        assert_eq!(tmdb_size("http://198.51.100.7/x.jpg", "w185"), "");
        assert_eq!(
            tmdb_size("http://other/cover.jpg", "w185"),
            "http://other/cover.jpg"
        );
    }

    #[test]
    fn country_tags_and_separators() {
        assert_eq!(strip_country("TR| TRT 1 HD"), "TRT 1 HD");
        assert_eq!(strip_country("TR|YABAN TV 4K"), "YABAN TV 4K");
        assert_eq!(strip_country("TR | EKOL SPORTS"), "TR | EKOL SPORTS");
        assert_eq!(strip_country("UK: BBC One"), "BBC One");
        assert_eq!(strip_country("A SPOR HD"), "A SPOR HD");
        assert!(is_separator("##### TR HABER #####"));
        assert!(is_separator("####### TABII SPORT ᴿᴬᵂ #######"));
        assert!(!is_separator("TR| A SPOR #1"));
    }

    #[test]
    fn channel_keys() {
        assert_eq!(channel_key("UK: BBC One HD"), "bbcone");
        assert_eq!(channel_key("TR | TRT Spor (Backup)"), "trtspor");
        assert_eq!(channel_key("Sky Sports F1 FHD"), "skysportsf1");
    }

    #[test]
    fn runtime_meta_genres() {
        assert_eq!(fmt_runtime(87), "1h 27m");
        assert_eq!(fmt_runtime(45), "45m");
        assert_eq!(fmt_runtime(0), "");
        assert_eq!(meta_line(&["2024", "", "Drama"]), "2024 · Drama");
        assert_eq!(
            genres_str(&["Drama", "Drama", "Crime", "War"], 2),
            "Drama, Crime"
        );
    }

    #[test]
    fn iso8601() {
        assert_eq!(parse_iso8601("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_iso8601("2024-05-01T12:34:56.1234567Z"),
            Some(1_714_566_896)
        );
        assert_eq!(
            parse_iso8601("2024-05-01T14:34:56+02:00"),
            Some(1_714_566_896)
        );
        assert_eq!(parse_iso8601("2000-02-29 00:00:00"), Some(951_782_400));
        assert_eq!(parse_iso8601("garbage"), None);
    }

    #[test]
    fn fileinfo() {
        assert_eq!(
            fileinfo_probe(&json!({"video": {"width": "1920"}})),
            "1080p"
        );
        assert_eq!(
            fileinfo_probe(
                &json!({"video": {"width": 3840, "color_transfer": "smpte2084"},
                                   "audio": {"codec_name": "eac3", "channels": 6}})
            ),
            "4K · HDR10 · Dolby Digital+ 5.1"
        );
        assert_eq!(fileinfo_probe(&json!([])), "");
        let jf = vec![
            json!({"Type": "Video", "Width": 1920, "Height": 1080, "VideoRangeType": "SDR"}),
            json!({"Type": "Audio", "Codec": "ac3", "Channels": 6}),
            json!({"Type": "Audio", "Codec": "aac", "Channels": 2}),
        ];
        assert_eq!(fileinfo_jellyfin(&jf), "1080p · Dolby Digital 5.1");
        let dv = vec![
            json!({"Type": "Video", "Width": 3840, "Height": 1600, "VideoRangeType": "DOVIWithHDR10"}),
        ];
        assert_eq!(fileinfo_jellyfin(&dv), "4K · Dolby Vision");
    }
}
