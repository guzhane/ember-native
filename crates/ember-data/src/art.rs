//! Disk cache for Spotlight / Home / favourite art (`~/.cache/ember/art/`).
//!
//! Files are named by a stable hash of their URL, so the store can map a URL to its cached
//! copy without a lookup table, and a changed URL is a new file (never overwritten in place
//! while the renderer may be reading it). The renderer decodes and resizes on load; the URLs
//! sync downloads are already TMDb/Jellyfin size variants close to display size, so there is
//! no separate pre-scaling step.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// FNV-1a 64: stable across Rust releases (std's `DefaultHasher` is not).
fn fnv1a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Cache file stem for `url` (16 hex digits).
pub fn stem(url: &str) -> String {
    format!("{:016x}", fnv1a(url))
}

const EXTS: [&str; 3] = ["jpg", "png", "webp"];

/// The cached copy of `url` in `dir`, if downloaded. The extension follows the served
/// content type, because the renderer picks its decoder by extension.
pub fn find(dir: &Path, url: &str) -> Option<PathBuf> {
    let stem = stem(url);
    EXTS.iter()
        .map(|e| dir.join(format!("{stem}.{e}")))
        .find(|p| p.exists())
}

fn ext_for(content_type: &str, url: &str) -> &'static str {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("png") {
        return "png";
    }
    if ct.contains("webp") {
        return "webp";
    }
    if ct.contains("jpeg") || ct.contains("jpg") {
        return "jpg";
    }
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if path.ends_with(".png") {
        "png"
    } else if path.ends_with(".webp") {
        "webp"
    } else {
        "jpg"
    }
}

/// Largest image accepted. Posters and backdrops are well under 5 MB; a broken or hostile URL
/// (provider icons can point anywhere) must not fill the Pi's memory, since the body is
/// buffered, nor its disk.
pub const MAX_BYTES: usize = 16 << 20;

/// Downloads `url` into `dir` unless it is already there; returns the local path.
/// Written to a temp file and renamed, so a reader never sees half an image.
pub async fn fetch(client: &reqwest::Client, url: &str, dir: &Path) -> Result<PathBuf, String> {
    if let Some(p) = find(dir, url) {
        return Ok(p);
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("art dir: {e}"))?;
    let mut resp = client
        .get(url)
        .send()
        .await
        // Without the URL: provider icons live on the provider's host, which is a secret.
        .map_err(|e| format!("art: {}", e.without_url()))?;
    if !resp.status().is_success() {
        return Err(format!("art: HTTP {}", resp.status().as_u16()));
    }
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if !ctype.is_empty() && !ctype.starts_with("image/") {
        return Err(format!("art: not an image ({ctype})"));
    }
    let path = dir.join(format!("{}.{}", stem(url), ext_for(&ctype, url)));
    let too_big = || format!("art: larger than {} MB", MAX_BYTES >> 20);
    if resp.content_length().is_some_and(|n| n > MAX_BYTES as u64) {
        return Err(too_big());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("art: {}", e.without_url()))?
    {
        if bytes.len() + chunk.len() > MAX_BYTES {
            return Err(too_big());
        }
        bytes.extend_from_slice(&chunk);
    }
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, &bytes).map_err(|e| format!("art write: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("art rename: {e}"))?;
    Ok(path)
}

/// Deletes cached files that are not named in `keep` (cache file names), whose stem is not in
/// `refs` (stems of URLs the database still points at, so a path the UI holds stays valid)
/// and that were not written at or after `since` (this session's downloads). Returns how many
/// went.
pub fn prune(
    dir: &Path,
    keep: &HashSet<String>,
    refs: &HashSet<String>,
    since: std::time::SystemTime,
) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let stem = name.split('.').next().unwrap_or("");
        let fresh = e
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t >= since);
        if !keep.contains(&name)
            && !refs.contains(stem)
            && !fresh
            && e.file_type().is_ok_and(|t| t.is_file())
            && std::fs::remove_file(e.path()).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serves `body_len` bytes of a JPEG-typed body, with or without a Content-Length.
    fn serve(body_len: usize, with_len: bool) -> String {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut c, _)) = l.accept() {
                let mut req = [0u8; 1024];
                let _ = c.read(&mut req);
                let len = if with_len {
                    format!("Content-Length: {body_len}\r\n")
                } else {
                    String::new()
                };
                let _ = write!(
                    c,
                    "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\n{len}Connection: close\r\n\r\n"
                );
                let chunk = vec![0u8; 64 * 1024];
                let mut left = body_len;
                while left > 0 {
                    let n = left.min(chunk.len());
                    if c.write_all(&chunk[..n]).is_err() {
                        return;
                    }
                    left -= n;
                }
            }
        });
        format!("http://{addr}/big.jpg")
    }

    #[tokio::test]
    async fn oversized_downloads_are_refused() {
        let d = std::env::temp_dir().join(format!("ember-art-cap-{}", std::process::id()));
        let http = crate::clients::http_client();
        for with_len in [true, false] {
            let url = serve(MAX_BYTES + 1, with_len);
            let e = fetch(&http, &url, &d).await.unwrap_err();
            assert!(e.contains("larger than"), "{e}");
            assert!(find(&d, &url).is_none());
        }
        let url = serve(1000, false);
        assert!(fetch(&http, &url, &d).await.is_ok());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn stable_names_and_types() {
        assert_eq!(
            stem("https://image.tmdb.org/t/p/w1280/a.jpg"),
            stem("https://image.tmdb.org/t/p/w1280/a.jpg")
        );
        assert_ne!(stem("http://x/a.jpg"), stem("http://x/b.jpg"));
        assert_eq!(stem("abc").len(), 16);
        assert_eq!(ext_for("image/png", "http://x/Items/1/Images/Logo"), "png");
        assert_eq!(ext_for("", "http://x/l.PNG?x=1"), "png");
        assert_eq!(ext_for("image/jpeg", "http://x/a.png"), "jpg");
        let d = tempfile::tempdir().unwrap();
        assert!(find(d.path(), "u").is_none());
        std::fs::write(d.path().join(format!("{}.png", stem("u"))), b"x").unwrap();
        assert!(find(d.path(), "u")
            .unwrap()
            .to_string_lossy()
            .ends_with(".png"));
    }

    #[test]
    fn prune_keeps_listed() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.jpg"), b"x").unwrap();
        std::fs::write(d.path().join("b.jpg"), b"x").unwrap();
        std::fs::write(d.path().join(format!("{}.png", stem("http://x/c"))), b"x").unwrap();
        let keep: HashSet<String> = ["a.jpg".to_string()].into();
        let refs: HashSet<String> = [stem("http://x/c")].into();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        assert_eq!(prune(d.path(), &keep, &refs, later), 1, "b goes; a kept, c referenced");
        assert!(d.path().join("a.jpg").exists());
        assert!(!d.path().join("b.jpg").exists());
        // Written this session: kept even when nothing lists it.
        std::fs::write(d.path().join("e.jpg"), b"x").unwrap();
        let start = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        assert_eq!(prune(d.path(), &HashSet::new(), &HashSet::new(), start), 0);
    }
}
