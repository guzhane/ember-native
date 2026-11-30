//! Credential masking for anything that may carry a stream URL (SPEC §6: never log raw stream
//! URLs). Xtream puts the account in the path (`/live/<user>/<pass>/123.ts`), Jellyfin and
//! Xtream's API put tokens in the query (`api_key=`, `password=`) or in headers
//! (`Authorization: MediaBrowser … Token="…"`, `X-Emby-Token: …`).
//!
//! Works on free text, not just bare URLs, because mpv's own log lines and error messages embed
//! the URL anywhere, sometimes percent-encoded or with `\"`-escaped quotes. ember-data owns the
//! canonical helper; this local copy keeps the player independent of it. Exact values the
//! pattern rules can't see (the provider host, a password in free text) go through
//! [`scrub`] with the app's secrets list ([`crate::Config::secrets`]).

const PATH_KINDS: [&str; 3] = ["live", "movie", "series"];
const SECRET_KEYS: [&str; 9] = [
    "api_key",
    "apikey",
    "x-emby-token",
    "access_token",
    "token",
    "password",
    "username",
    "pass",
    "user",
];
/// Header names whose whole value is a credential (matched as `name:`).
const SECRET_HEADERS: [&str; 3] = ["authorization", "x-emby-token", "x-mediabrowser-token"];
/// Connection-level URLs whose host FFmpeg prints in errors (`tcp://host:port failed`).
const HOST_SCHEMES: [&str; 3] = ["tcp://", "udp://", "tls://"];
const MASK: &str = "***";
/// Exact secrets shorter than this are not replaced in free text (a 1–2 char value would shred
/// every log line); they are still masked in URL/header positions by the pattern rules.
pub const MIN_SECRET_LEN: usize = 3;

/// Returns `text` with Xtream path credentials, secret query/header values and connection hosts
/// replaced by `***`.
pub fn mask_secrets(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    // (start, end) byte ranges to replace; ASCII lowercasing keeps byte offsets identical.
    let mut spans: Vec<(usize, usize)> = Vec::new();
    path_spans(&lower, &mut spans);
    key_spans(text, &lower, &mut spans);
    header_spans(text, &lower, &mut spans);
    host_spans(text, &lower, &mut spans);
    apply(text, spans)
}

/// [`mask_secrets`] plus exact replacement of `secrets` (raw and percent-encoded), longest
/// first, for values that appear outside a recognisable position.
pub fn scrub(text: &str, secrets: &[String]) -> String {
    let mut all: Vec<String> = Vec::new();
    for s in secrets.iter().filter(|s| s.len() >= MIN_SECRET_LEN) {
        all.push(s.clone());
        let enc = percent_encode(s);
        if enc != *s {
            all.push(enc);
        }
    }
    all.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut out = text.to_string();
    for s in all {
        if out.contains(&s) {
            out = out.replace(&s, MASK);
        }
    }
    mask_secrets(&out)
}

fn percent_encode(s: &str) -> String {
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

fn apply(text: &str, mut spans: Vec<(usize, usize)>) -> String {
    if spans.is_empty() {
        return text.to_string();
    }
    spans.sort_unstable();
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    for (s, e) in spans {
        if e <= pos {
            continue; // inside a span already masked
        }
        let s = s.max(pos);
        out.push_str(&text[pos..s]);
        out.push_str(MASK);
        pos = e;
    }
    out.push_str(&text[pos..]);
    out
}

/// Characters ending a URL path segment or a bare value in free text.
fn ends_value(c: char) -> bool {
    c.is_whitespace() || matches!(c, '?' | '#' | '&' | '"' | '\'' | '\\' | ',' | ']' | ')')
}

/// `/<kind>/<user>/<pass>/…` and `/<kind>/<user>/<pass>` at the end of a URL, raw or with
/// percent-encoded slashes (`%2Flive%2Fu%2Fp%2F`).
fn path_spans(lower: &str, spans: &mut Vec<(usize, usize)>) {
    for sep in ["/", "%2f"] {
        for kind in PATH_KINDS {
            let needle = format!("{sep}{kind}{sep}");
            // Length of a segment starting at `s` (up to the next separator or value end).
            let seg = |s: usize| -> usize {
                let rest = &lower[s..];
                let mut n = rest.find(ends_value).unwrap_or(rest.len());
                n = n.min(rest.find('/').unwrap_or(n));
                if sep != "/" {
                    n = n.min(rest.find(sep).unwrap_or(n));
                }
                n
            };
            let mut from = 0;
            while let Some(i) = lower[from..].find(&needle) {
                let start = from + i + needle.len();
                from = start;
                let user_len = seg(start);
                let user_end = start + user_len;
                if user_len == 0 || !lower[user_end..].starts_with(sep) {
                    continue; // `/movie/trailer.mp4`: one segment, not an account
                }
                let pass_start = user_end + sep.len();
                let pass_len = seg(pass_start);
                if pass_len == 0 {
                    continue;
                }
                spans.push((start, user_end));
                spans.push((pass_start, pass_start + pass_len));
                from = pass_start + pass_len;
            }
        }
    }
}

/// `key=value` for secret keys; quoted values (`"…"`, `\"…\"`, `'…'`) are masked whole.
fn key_spans(text: &str, lower: &str, spans: &mut Vec<(usize, usize)>) {
    let bytes = text.as_bytes();
    for key in SECRET_KEYS {
        let mut from = 0;
        while let Some(i) = lower[from..].find(key) {
            let at = from + i;
            from = at + key.len();
            // A whole key: start of text or after a separator, followed by '='.
            let before_ok = at == 0
                || matches!(
                    bytes[at - 1],
                    b'?' | b'&' | b' ' | b'\t' | b',' | b';' | b'"' | b'[' | b'(' | b'{'
                );
            if !before_ok || !lower[from..].starts_with('=') {
                continue;
            }
            let vstart = from + 1;
            let (s, e) = value_span(text, vstart);
            if e > s {
                spans.push((s, e));
            }
            from = e.max(vstart);
        }
    }
}

/// The value starting at `vstart`: quoted (up to the matching quote, quotes kept) or bare.
fn value_span(text: &str, vstart: usize) -> (usize, usize) {
    let rest = &text[vstart..];
    for q in ["\\\"", "\"", "'"] {
        if let Some(inner) = rest.strip_prefix(q) {
            let s = vstart + q.len();
            let n = inner.find(q).unwrap_or(inner.len());
            return (s, s + n);
        }
    }
    let n = rest.find(ends_value).unwrap_or(rest.len());
    (vstart, vstart + n)
}

/// `Authorization: …` / `X-Emby-Token: …`: the whole header value, up to an unescaped quote
/// (the end of an mpv string list item), a closing bracket, a line end or the end of text.
fn header_spans(text: &str, lower: &str, spans: &mut Vec<(usize, usize)>) {
    let bytes = text.as_bytes();
    for name in SECRET_HEADERS {
        let needle = format!("{name}:");
        let mut from = 0;
        while let Some(i) = lower[from..].find(&needle) {
            let at = from + i;
            from = at + needle.len();
            if at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'-') {
                continue;
            }
            let mut s = from;
            while s < bytes.len() && bytes[s] == b' ' {
                s += 1;
            }
            let mut e = s;
            while e < bytes.len() {
                match bytes[e] {
                    b'"' if bytes[e - 1] != b'\\' => break,
                    b']' | b'\n' | b'\r' => break,
                    _ => e += 1,
                }
            }
            if e > s {
                spans.push((s, e));
            }
            from = e.max(from);
        }
    }
}

/// `tcp://host:port` (FFmpeg connection errors): the host. A port alone is not a secret.
fn host_spans(text: &str, lower: &str, spans: &mut Vec<(usize, usize)>) {
    for scheme in HOST_SCHEMES {
        let mut from = 0;
        while let Some(i) = lower[from..].find(scheme) {
            let s = from + i + scheme.len();
            let rest = &text[s..];
            let n = rest
                .find(|c: char| ends_value(c) || c == '/' || c == ':')
                .unwrap_or(rest.len());
            // Bracketed IPv6 literal: up to the closing bracket.
            let n = if rest.starts_with('[') {
                rest.find(']').map_or(n, |j| j + 1)
            } else {
                n
            };
            if n > 0 {
                spans.push((s, s + n));
            }
            from = s + n.max(1).min(rest.len());
            if rest.is_empty() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xtream_paths() {
        assert_eq!(
            mask_secrets("http://h:8080/live/bob/s3cret/123.ts"),
            "http://h:8080/live/***/***/123.ts"
        );
        assert_eq!(
            mask_secrets("http://h/movie/bob/pw/9.mkv"),
            "http://h/movie/***/***/9.mkv"
        );
        assert_eq!(
            mask_secrets("[ffmpeg] http: HTTP error 404 for http://h/series/a/b/1.mp4 then http://h/live/c/d/2.m3u8"),
            "[ffmpeg] http: HTTP error 404 for http://h/series/***/***/1.mp4 then http://h/live/***/***/2.m3u8"
        );
        // Not credentials: only one segment before the file name.
        assert_eq!(mask_secrets("/movie/trailer.mp4"), "/movie/trailer.mp4");
        assert_eq!(
            mask_secrets("http://h/LIVE/u/p/1.ts"),
            "http://h/LIVE/***/***/1.ts"
        );
    }

    #[test]
    fn xtream_path_edge_cases() {
        // F13: account at the very end of the URL (no stream segment).
        assert_eq!(mask_secrets("http://h/movie/U/P"), "http://h/movie/***/***");
        assert_eq!(
            mask_secrets("open http://h/series/U/P failed"),
            "open http://h/series/***/*** failed"
        );
        // F13: percent-encoded (URL inside a URL, e.g. a proxied stream).
        assert_eq!(
            mask_secrets("http%3A%2F%2Fh%2Flive%2FU%2FP%2F1.ts"),
            "http%3A%2F%2Fh%2Flive%2F***%2F***%2F1.ts"
        );
        assert_eq!(
            mask_secrets("x=http%3a%2f%2fh%2fmovie%2fU%2fP"),
            "x=http%3a%2f%2fh%2fmovie%2f***%2f***"
        );
    }

    #[test]
    fn query_secrets() {
        assert_eq!(
            mask_secrets("http://jf/Videos/1/stream?static=true&api_key=abc123&x=1"),
            "http://jf/Videos/1/stream?static=true&api_key=***&x=1"
        );
        assert_eq!(
            mask_secrets("http://x/player_api.php?username=bob&password=pw"),
            "http://x/player_api.php?username=***&password=***"
        );
        // "user" inside another key or path is left alone.
        assert_eq!(
            mask_secrets("http://x/users/1?superuser=1"),
            "http://x/users/1?superuser=1"
        );
        assert_eq!(mask_secrets("no secrets here"), "no secrets here");
        assert_eq!(
            mask_secrets("Ünïcode /live/ü/p/1 ok"),
            "Ünïcode /live/***/***/1 ok"
        );
    }

    #[test]
    fn jellyfin_auth_header() {
        // F1: FFmpeg trace form.
        let t = mask_secrets(r#"Authorization: MediaBrowser Client="Ember", Token="T0KEN""#);
        assert!(!t.contains("T0KEN"), "{t}");
        // F1: mpv `Set property: http-header-fields=[...]` form with \"-escaped quotes.
        let t = mask_secrets(
            r#"Set property: http-header-fields=["Authorization: MediaBrowser Client=\"Ember\", Token=\"T0KEN\""] -> 1"#,
        );
        assert!(!t.contains("T0KEN"), "{t}");
        assert!(t.ends_with(r#""] -> 1"#), "{t}");
        // Token=" alone (no header name), quotes kept.
        assert_eq!(
            mask_secrets(r#"MediaBrowser Token="T0KEN""#),
            r#"MediaBrowser Token="***""#
        );
        assert_eq!(
            mask_secrets(r#"Token=\"T0KEN\", Version=\"1\""#),
            r#"Token=\"***\", Version=\"1\""#
        );
        // F13: X-Emby-Token header.
        assert_eq!(mask_secrets("X-Emby-Token: T0KEN"), "X-Emby-Token: ***");
        assert_eq!(
            mask_secrets(r#"["x-emby-token: T0KEN","User-Agent: ember"]"#),
            r#"["x-emby-token: ***","User-Agent: ember"]"#
        );
        // Bearer tokens via Authorization.
        assert!(!mask_secrets("authorization: Bearer abc.def").contains("abc"));
        // Not a header: a word ending in "authorization".
        assert_eq!(mask_secrets("preauthorization: x"), "preauthorization: x");
    }

    #[test]
    fn connection_hosts() {
        // F2: FFmpeg connection errors name the provider host.
        assert_eq!(
            mask_secrets(
                "tcp: Connection to tcp://provider.example:8080 failed: Connection refused"
            ),
            "tcp: Connection to tcp://***:8080 failed: Connection refused"
        );
        assert_eq!(mask_secrets("tcp://[2001:db8::1]:80"), "tcp://***:80");
        assert_eq!(mask_secrets("tcp://"), "tcp://");
    }

    #[test]
    fn scrub_exact_secrets() {
        let secrets = vec![
            "provider.example".to_string(),
            "p@ss w".to_string(),
            "ab".to_string(),
        ];
        assert_eq!(
            scrub(
                "HTTP error for http://provider.example/x p@ss w p%40ss%20w ab",
                &secrets
            ),
            "HTTP error for http://***/x *** *** ab"
        );
        // Pattern rules still apply on top.
        assert_eq!(
            scrub("http://h/live/u/pw/1.ts", &secrets),
            "http://h/live/***/***/1.ts"
        );
    }
}
