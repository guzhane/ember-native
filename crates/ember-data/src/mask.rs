//! Secret masking for anything that may reach a log, an error message or the screen.
//!
//! SPEC §6: never log credentials, tokens or raw stream URLs. Xtream puts the username and
//! password in the stream *path* (`/movie/<user>/<pass>/123.mkv`) and in the API query string,
//! MDBList puts its key in `?apikey=`, and `reqwest::Error` prints the full request URL, so every
//! error string from a client goes through [`mask_url`] before it leaves this crate.

use regex_lite::Regex;
use std::sync::OnceLock;

fn stream_path() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"/(live|movie|series)/[^/\s'"]+/[^/\s'"]+/"#).unwrap())
}

fn query_secret() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)\b(apikey|api_key|api-key|password|username|token|access_token|refresh_token|client_secret|device_code)=[^&\s'"]+"#,
        )
        .unwrap()
    })
}

fn bearer() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)\b(bearer\s+|token=")[^\s'",]+"#).unwrap())
}

/// Masks credentials in a URL or in any text that may contain one: Xtream stream paths become
/// `/movie/***/***/`, secret query parameters become `apikey=***`, and `Bearer`/`Token="…"`
/// header values are hidden. Safe to call on text that has no URL in it.
pub fn mask_url(text: &str) -> String {
    let s = stream_path().replace_all(text, "/$1/***/***/");
    let s = bearer().replace_all(&s, "${1}***");
    query_secret().replace_all(&s, "$1=***").into_owned()
}

/// [`mask_url`] plus exact-value replacement of known secrets (and their percent-encoded
/// forms), for text where a secret may appear outside a recognisable URL position.
pub fn scrub(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_string();
    let mut all: Vec<String> = Vec::new();
    for s in secrets.iter().filter(|s| s.len() >= 4) {
        all.push(s.to_string());
        all.push(percent_encode(s));
    }
    all.sort_by_key(|s| std::cmp::Reverse(s.len()));
    for s in all {
        out = out.replace(&s, "***");
    }
    mask_url(&out)
}

/// Percent-encodes everything but RFC 3986 unreserved characters (used for URL path segments
/// and for matching encoded secrets).
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_xtream_stream_paths() {
        assert_eq!(
            mask_url("http://h:8080/movie/alice/s3cr3t/123.mkv"),
            "http://h:8080/movie/***/***/123.mkv"
        );
        assert_eq!(
            mask_url("GET http://h/live/u/p/9.ts failed"),
            "GET http://h/live/***/***/9.ts failed"
        );
        assert_eq!(
            mask_url("http://h/series/u%40x/p%2F/7.mp4"),
            "http://h/series/***/***/7.mp4"
        );
    }

    #[test]
    fn masks_query_secrets() {
        assert_eq!(
            mask_url("http://h/player_api.php?username=alice&password=pw&action=get_vod_streams"),
            "http://h/player_api.php?username=***&password=***&action=get_vod_streams"
        );
        assert_eq!(
            mask_url("https://api.mdblist.com/imdb/movie/tt1?apikey=ABCDEF"),
            "https://api.mdblist.com/imdb/movie/tt1?apikey=***"
        );
        assert_eq!(mask_url("x?api_key=1&ApiKey=2"), "x?api_key=***&ApiKey=***");
    }

    #[test]
    fn masks_auth_headers() {
        assert_eq!(
            mask_url("Authorization: Bearer abc.def"),
            "Authorization: Bearer ***"
        );
        assert_eq!(
            mask_url(r#"MediaBrowser Client="ember", Token="t0k3n""#),
            r#"MediaBrowser Client="ember", Token="***""#
        );
    }

    #[test]
    fn leaves_plain_text_alone() {
        let s = "http://h/movie/123.mkv and /library/movies/";
        assert_eq!(mask_url(s), s);
    }

    #[test]
    fn scrub_replaces_raw_and_encoded_secrets() {
        let out = scrub("failed for p@ss word and p%40ss%20word", &["p@ss word"]);
        assert!(!out.contains("p@ss"), "{out}");
        assert!(!out.contains("p%40ss"), "{out}");
    }
}
