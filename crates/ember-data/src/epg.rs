//! Live TV programme guide (EPG): parsing the provider's guide, picking "now / next", and the
//! background guide pass the sync thread runs.
//!
//! # Source (measured against the real provider, 2026-11-29)
//!
//! | | `xmltv.php` (full guide) | `get_short_epg` per guide id |
//! |---|---|---|
//! | Size | 70 MB, 3 792 channels, 216 142 programmes | 1.1 MB for all 38 ids (`limit=100`) |
//! | Time (laptop) | 61 s | 19 s incl. pauses |
//! | Useful ids | the same 38 TR ids + `TRTWorld.tr` (on a UK stream) | 38 |
//!
//! Only 42 of the 381 curated channels carry an `epg_channel_id` (38 distinct). The old Kodi
//! setup streamed `xmltv.php` and kept exactly those ids (`iptv_trek_live.py`). The full XML
//! adds nothing for the curated grid, so the guide comes from `get_short_epg`, one small JSON
//! request per distinct guide id, parsed and stored one channel at a time (nothing large is
//! ever held in memory). A stream without its own id shares the guide of a curated sibling
//! with the same [`crate::text::channel_key`] (`TRT 1 4K` → `TRT1.tr` of `TRT 1 HD`), only when
//! that key maps to exactly one id: 32 more channels, 74 in all.
//!
//! # Data quirks handled here
//!
//! - `title` and `description` are base64 (UTF-8 inside); undecodable values are kept as is.
//! - `start`/`end` strings are in the provider's zone (UTC for this one); `start_timestamp` /
//!   `stop_timestamp` are unix seconds and are what we store. The strings are only a fallback,
//!   read as UTC. Display converts with the box's local offset ([`local_clock`]).
//! - Overlapping entries: the provider merges sources, so a slot can hold both a placeholder
//!   ("Dizi", "Program") and the real title, or two entries with the same start. "Now" is the
//!   most specific programme on air (real title before placeholder, then shortest, then latest
//!   start); "next" is the first programme starting at or after now's end. Entries longer
//!   than 12 h (a 25 h film, 90 h fillers) are dropped as junk.

use crate::clients::xtream::Xtream;
use crate::model::{NowNext, Programme};
use crate::store::{now, Store};
use serde_json::Value;
use std::time::Duration;

/// Guide data kept from `now - KEEP_PAST` …
pub const KEEP_PAST: i64 = 2 * 3600;
/// … to `now + KEEP_AHEAD`.
pub const KEEP_AHEAD: i64 = 24 * 3600;
/// How often the background pass refreshes the guide. The shortest forward coverage measured
/// at the provider was 7.8 h, so 3 h keeps "next" filled with room for a failed pass.
pub const REFRESH_SECS: i64 = 3 * 3600;
/// Programmes asked per guide id (`get_short_epg&limit=`); 100 reaches ≥ 32 h ahead on the
/// busiest news channels.
pub const SHORT_EPG_LIMIT: u32 = 100;
/// Longer entries are provider junk and dropped (seen: a 25 h film, 90–99 h "Program"
/// fillers, 10 of 796 real rows); showing nothing beats showing a wrong title.
pub const MAX_PROGRAMME_SECS: i64 = 12 * 3600;
/// Consecutive failed guide requests after which a pass gives up (provider down).
pub const MAX_FAILS: u32 = 2;

/// One guide row as stored (`epg` table).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpgRow {
    pub start: i64,
    pub stop: i64,
    pub title: String,
    pub description: String,
}

/// Decodes standard base64 (padding optional, whitespace ignored). `None` when `s` is not
/// base64.
pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    }
    let bytes: Vec<u8> = s.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    let body = {
        let mut end = bytes.len();
        while end > 0 && bytes[end - 1] == b'=' {
            end -= 1;
        }
        if bytes.len() - end > 2 {
            return None;
        }
        &bytes[..end]
    };
    if body.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(body.len() * 3 / 4);
    for chunk in body.chunks(4) {
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            n |= val(c)? << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

/// A provider text field: base64 UTF-8 when it decodes cleanly, else the raw string.
pub fn guide_text(s: &str) -> String {
    let t = s.trim();
    if t.is_empty() {
        return String::new();
    }
    match b64_decode(t).map(String::from_utf8) {
        Some(Ok(d)) if !d.chars().any(|c| c.is_control() && c != '\n' && c != '\t') => {
            d.trim().to_string()
        }
        _ => t.to_string(),
    }
}

/// `YYYY-MM-DD HH:MM:SS` read as UTC (fallback when a listing has no timestamps).
fn parse_utc(s: &str) -> Option<i64> {
    let s = s.trim();
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi) = (num(11, 13)?, num(14, 16)?);
    let sec = num(17, 19).unwrap_or(0);
    Some(days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + sec)
}

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn ts(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Rows of a `get_short_epg` / `get_simple_data_table` answer that overlap `[from, to)`,
/// sorted by start, exact duplicates dropped.
pub fn parse_listings(v: &Value, from: i64, to: i64) -> Vec<EpgRow> {
    let list = v
        .get("epg_listings")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut out: Vec<EpgRow> = list
        .iter()
        .filter_map(|l| {
            let start =
                ts(l.get("start_timestamp")).or_else(|| parse_utc(l.get("start")?.as_str()?))?;
            let stop = ts(l.get("stop_timestamp"))
                .or_else(|| parse_utc(l.get("end").or(l.get("stop"))?.as_str()?))?;
            if stop <= start || stop - start > MAX_PROGRAMME_SECS || stop <= from || start >= to {
                return None;
            }
            let title = guide_text(l.get("title")?.as_str()?);
            if title.is_empty() {
                return None;
            }
            let description = l
                .get("description")
                .and_then(Value::as_str)
                .map(guide_text)
                .unwrap_or_default();
            Some(EpgRow {
                start,
                stop,
                title,
                description,
            })
        })
        .collect();
    out.sort_by(|a, b| (a.start, a.stop, &a.title).cmp(&(b.start, b.stop, &b.title)));
    out.dedup_by(|a, b| a.start == b.start && a.stop == b.stop && a.title == b.title);
    out
}

/// Placeholder titles the provider puts over real ones ("Dizi" = series, "Program").
fn generic(title: &str) -> bool {
    const WORDS: [&str; 7] = [
        "dizi", "program", "film", "sinema", "belgesel", "tba", "n/a",
    ];
    let t = title.trim();
    WORDS.iter().any(|w| t.eq_ignore_ascii_case(w)) || matches!(t, "Yayın" | "YAYIN" | "yayın")
}

/// Now and next from one channel's rows at unix time `at`. `rows` must be sorted by start
/// (as [`parse_listings`] and the store return them).
pub fn now_next(rows: &[EpgRow], at: i64) -> (Option<&EpgRow>, Option<&EpgRow>) {
    let rank = |r: &EpgRow| (generic(&r.title), r.stop - r.start, -r.start);
    // Rows up to `split` have started; the guide keeps only ~2 h of the past, so the scan
    // back is short.
    let split = rows.partition_point(|r| r.start <= at);
    let now = rows[..split]
        .iter()
        .filter(|r| at < r.stop)
        .min_by_key(|r| rank(r));
    let after = now.map_or(at, |n| n.stop);
    let first = split + rows[split..].partition_point(|r| r.start < after);
    let next = rows.get(first).and_then(|f| {
        rows[first..]
            .iter()
            .take_while(|r| r.start == f.start)
            .min_by_key(|r| rank(r))
    });
    (now, next)
}

fn programme(r: &EpgRow) -> Programme {
    Programme {
        title: r.title.clone(),
        start: r.start,
        stop: r.stop,
        description: r.description.clone(),
    }
}

/// [`NowNext`] for one channel from its rows.
pub fn now_next_for(stream_id: i64, rows: &[EpgRow], at: i64) -> NowNext {
    let (n, x) = now_next(rows, at);
    NowNext {
        stream_id,
        now: n.map(programme),
        next: x.map(programme),
    }
}

/// `HH:MM` of unix time `t` at UTC offset `offset` seconds (`+10800` for Europe/Istanbul).
pub fn clock(t: i64, offset: i64) -> String {
    let m = (t + offset).rem_euclid(86400) / 60;
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// `HH:MM` of `t` in the box's local time zone (TZ / `/etc/localtime`, DST-aware).
pub fn local_clock(t: i64) -> String {
    clock(t, crate::sync::utc_offset(t))
}

/// Earliest time a set of answers changes (a programme ends or the next one starts); re-query
/// then. `None` when nothing has a guide.
pub fn valid_until(list: &[NowNext]) -> Option<i64> {
    list.iter()
        .flat_map(|n| {
            [
                n.now.as_ref().map(|p| p.stop),
                n.next.as_ref().map(|p| p.start),
            ]
        })
        .flatten()
        .min()
}

/// Outcome of one guide pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EpgReport {
    /// Distinct guide ids asked for.
    pub ids: usize,
    /// Ids that answered with programmes.
    pub filled: usize,
    /// Programmes stored.
    pub programmes: usize,
    /// Failed requests (masked messages, at most a few).
    pub errors: Vec<String>,
}

/// One guide pass: `get_short_epg` per distinct guide id of the stored Live TV channels,
/// stored in one short transaction, then pruned to `[now - KEEP_PAST, now + KEEP_AHEAD)`.
/// Ids that fail or come back empty keep their previous rows. Gives up after
/// [`MAX_FAILS`] failed requests in a row.
pub async fn sync_guide(
    x: &Xtream,
    store: &mut Store,
    pause: Duration,
) -> Result<EpgReport, String> {
    let sources = store
        .epg_sources()
        .map_err(|e| format!("epg: store: {e}"))?;
    let mut rep = EpgReport {
        ids: sources.len(),
        ..Default::default()
    };
    if sources.is_empty() {
        return Ok(rep);
    }
    let mut fetched: Vec<(String, Vec<EpgRow>)> = Vec::new();
    let mut fails = 0;
    for (i, (key, sid)) in sources.iter().enumerate() {
        if i > 0 {
            tokio::time::sleep(pause).await;
        }
        let t = now();
        match x.short_epg(*sid, SHORT_EPG_LIMIT).await {
            Ok(v) => {
                fails = 0;
                let rows = parse_listings(&v, t - KEEP_PAST, t + KEEP_AHEAD);
                if !rows.is_empty() {
                    rep.filled += 1;
                    rep.programmes += rows.len();
                    fetched.push((key.clone(), rows));
                }
            }
            Err(e) => {
                fails += 1;
                if rep.errors.len() < 3 {
                    rep.errors.push(format!("{key}: {e}"));
                }
                if fails >= MAX_FAILS && e.is_transient() {
                    rep.errors
                        .push("provider not answering; pass stopped".into());
                    break;
                }
            }
        }
    }
    let keep: Vec<String> = sources.into_iter().map(|(k, _)| k).collect();
    store
        .replace_epg(&fetched, &keep, now())
        .map_err(|e| format!("epg: store: {e}"))?;
    if rep.filled == 0 && !rep.errors.is_empty() {
        return Err(format!("epg: {}", rep.errors.join("; ")));
    }
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn b64(s: &str) -> String {
        // Tiny encoder for the tests.
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let b = s.as_bytes();
        let mut o = String::new();
        for c in b.chunks(3) {
            let n = (c[0] as u32) << 16
                | (*c.get(1).unwrap_or(&0) as u32) << 8
                | *c.get(2).unwrap_or(&0) as u32;
            for i in 0..4 {
                if i <= c.len() {
                    o.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    o.push('=');
                }
            }
        }
        o
    }

    #[test]
    fn base64_titles() {
        // Real provider values.
        assert_eq!(
            guide_text("S29kIEFkxLEgS8SxcmxhbmfEscOn"),
            "Kod Adı Kırlangıç"
        );
        assert_eq!(guide_text("VGXFn2tpbGF0"), "Teşkilat");
        assert_eq!(guide_text("QW5hIEhhYmVy"), "Ana Haber");
        assert_eq!(
            guide_text("VHVyZ2F5IEJhxZ95YXlsYSBpbGUgTGV6emV0bGkgVGF2c2l5ZQ=="),
            "Turgay Başyayla ile Lezzetli Tavsiye"
        );
        // Padding dropped, all lengths.
        for s in ["a", "ab", "abc", "abcd", "Çocuk & Dini", "İğüşöç ĞÜŞİÖÇ"] {
            assert_eq!(guide_text(&b64(s)), s);
            assert_eq!(guide_text(b64(s).trim_end_matches('=')), s);
        }
        // Plain text and broken values stay as they are.
        assert_eq!(guide_text("Maç Önü"), "Maç Önü");
        assert_eq!(guide_text("News at 9!"), "News at 9!");
        assert_eq!(guide_text("abc=d"), "abc=d");
        assert_eq!(guide_text(""), "");
        // Valid base64 that is not UTF-8 text stays raw.
        assert_eq!(guide_text("//79"), "//79");
        assert_eq!(b64_decode("A"), None);
        assert_eq!(b64_decode("QQ==="), None);
    }

    #[test]
    fn timestamps_win_and_strings_are_utc() {
        let v = json!({"epg_listings": [
            // Real TRT 1 row: 14:30 UTC = 17:30 Istanbul.
            {"title": "S29kIEFkxLEgS8SxcmxhbmfEscOn", "start": "2026-11-29 14:30:00", "end": "2026-11-29 16:00:00",
             "start_timestamp": "1795962600", "stop_timestamp": "1795968000", "description": ""},
            // No timestamps: strings read as UTC.
            {"title": "QW5hIEhhYmVy", "start": "2026-11-29 16:00:00", "end": "2026-11-29 17:00:00"},
            // Numbers instead of strings.
            {"title": "VGXFn2tpbGF0", "start_timestamp": 1795971600, "stop_timestamp": 1795986900},
            // Broken rows.
            {"title": "", "start_timestamp": 1795971600, "stop_timestamp": 1795986900},
            {"title": "eA==", "start_timestamp": 1795971600, "stop_timestamp": 1795971600},
            {"title": "eA=="},
            // A 25 h "programme" (real TV 8.5 junk).
            {"title": "QWRzxLF6IEthaHJhbWFu", "start_timestamp": 1795891500, "stop_timestamp": 1795982400}
        ]});
        let r = parse_listings(&v, 0, i64::MAX);
        assert_eq!(r.len(), 3);
        assert_eq!((r[0].start, r[0].stop), (1795962600, 1795968000));
        assert_eq!((r[1].start, r[1].stop), (1795968000, 1795971600));
        assert_eq!(r[1].title, "Ana Haber");
        assert_eq!(clock(r[0].start, 3 * 3600), "17:30");
        assert_eq!(clock(r[1].start, 3 * 3600), "19:00");
        assert_eq!(clock(r[1].start, 0), "16:00");
        assert_eq!(clock(1795986900, 3 * 3600), "00:15");
        assert_eq!(clock(1795986900, -5 * 3600), "16:15");
        // Window: rows ending before `from` or starting at/after `to` are dropped.
        let w = parse_listings(&v, 1795968000, 1795971600);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].title, "Ana Haber");
    }

    fn row(start: i64, stop: i64, title: &str) -> EpgRow {
        EpgRow {
            start,
            stop,
            title: title.into(),
            description: String::new(),
        }
    }

    #[test]
    fn now_next_with_real_overlaps() {
        let h = 3600;
        // Shapes seen on TRT 1 / ATV / Star (UTC hours of one day).
        let trt1 = vec![
            row(17 * h, 21 * h + 900, "Teşkilat"),
            row(21 * h + 900, 22 * h + 1800, "3'te 3"),
            row(21 * h + 900, 23 * h + 3540, "Program"),
            row(22 * h + 1800, 26 * h + 1200, "Dizi"),
        ];
        let (n, x) = now_next(&trt1, 21 * h + 1800);
        assert_eq!(n.unwrap().title, "3'te 3");
        assert_eq!(x.unwrap().title, "Dizi");
        let (n, x) = now_next(&trt1, 20 * h);
        assert_eq!(n.unwrap().title, "Teşkilat");
        assert_eq!(x.unwrap().title, "3'te 3"); // not the "Program" placeholder at the same start
        let atv = vec![
            row(12 * h + 1800, 16 * h, "Dizi"),
            row(12 * h + 1800, 16 * h, "Güneşin Doğduğu Yer"),
            row(16 * h, 17 * h, "ATV Ana Haber"),
            row(20 * h + 1200, 23 * h + 1200, "Dizi"),
            row(21 * h + 1200, 24 * h, "Altı Üstü İstanbul"),
            row(23 * h + 1200, 26 * h, "Bir Gece Masalı"),
            row(24 * h, 26 * h + 1800, "Bir Gece Masalı"),
        ];
        let (n, x) = now_next(&atv, 15 * h);
        assert_eq!(n.unwrap().title, "Güneşin Doğduğu Yer");
        assert_eq!(x.unwrap().title, "ATV Ana Haber");
        let (n, x) = now_next(&atv, 21 * h + 1800);
        assert_eq!(n.unwrap().title, "Altı Üstü İstanbul");
        let x = x.unwrap();
        assert_eq!((x.title.as_str(), x.start), ("Bir Gece Masalı", 24 * h));
        // Gap in the guide: nothing on now, next is the first future start.
        let (n, x) = now_next(&atv, 17 * h + 60);
        assert!(n.is_none());
        assert_eq!(x.unwrap().start, 20 * h + 1200);
        // Past the end of the guide.
        assert_eq!(now_next(&atv, 30 * h), (None, None));
        assert_eq!(now_next(&[], 0), (None, None));
    }

    #[test]
    fn valid_until_is_the_first_change() {
        let a = now_next_for(1, &[row(0, 100, "a"), row(100, 200, "b")], 50);
        let b = now_next_for(2, &[row(80, 300, "c")], 50);
        let none = now_next_for(3, &[], 50);
        assert_eq!(valid_until(&[a.clone(), b, none.clone()]), Some(80));
        assert_eq!(valid_until(&[a]), Some(100));
        assert_eq!(valid_until(&[none]), None);
    }
}
