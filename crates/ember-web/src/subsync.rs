//! Automatic subtitle synchronization via audio speech-activity cross-correlation
//! (using `ffmpeg` to decode a short mono PCM window) or reference-track alignment.

use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// Sample rate for audio analysis (8 kHz mono covers the 300–3000 Hz speech band cleanly).
pub const SAMPLE_RATE: usize = 8000;
/// Frame size in milliseconds for activity envelopes and coarse cross-correlation.
pub const FRAME_MS: usize = 100;
/// Samples per 100 ms frame at 8 kHz.
const SAMPLES_PER_FRAME: usize = SAMPLE_RATE * FRAME_MS / 1000;
/// Maximum offset searched in each direction (seconds).
pub const MAX_SHIFT_SECS: f64 = 120.0;
/// Default audio window duration to decode (seconds).
pub const DEFAULT_WINDOW_SECS: f64 = 420.0;
/// Upper bound on PCM bytes read from `ffmpeg` (covers ~17 min at 8 kHz s16le).
const MAX_PCM_BYTES: usize = 16 * 1024 * 1024;
/// Minimum correlation required to accept an automatic sync result.
pub const MIN_CONFIDENCE: f32 = 0.08;

/// Common cinema/broadcast framerate ratios tested during alignment.
const CANDIDATE_SCALES: &[f64] = &[
    1.0,
    23.976 / 25.0,
    25.0 / 23.976,
    23.976 / 24.0,
    24.0 / 23.976,
];

/// Result of aligning a subtitle track against audio or a reference subtitle track.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncAlignment {
    /// Additive offset in seconds: `t_synced = t_orig * scale + offset_secs`.
    pub offset_secs: f64,
    /// Multiplicative time scale (1.0 for pure offset, or e.g. 25/23.976 for FPS drift).
    pub scale: f64,
    /// Normalized Pearson correlation in `[-1.0, 1.0]`.
    pub confidence: f32,
}

impl SyncAlignment {
    /// True when the computed adjustment is negligible (< 150 ms and no FPS change).
    pub fn is_already_synced(&self) -> bool {
        self.offset_secs.abs() < 0.15 && (self.scale - 1.0).abs() < 0.001
    }

    /// Human-readable status toast for the TV OSD.
    pub fn summary_message(&self) -> String {
        if self.is_already_synced() {
            return "Subtitle is already in sync".into();
        }
        let sign = if self.offset_secs >= 0.0 { "+" } else { "" };
        if (self.scale - 1.0).abs() >= 0.001 {
            format!("Synced subtitle ({sign}{:.1}s, FPS adjusted)", self.offset_secs)
        } else {
            format!("Synced subtitle ({sign}{:.1}s)", self.offset_secs)
        }
    }
}

/// Parses a WebVTT/SRT timestamp (`HH:MM:SS.mmm`, `MM:SS.mmm`, or comma decimal) into seconds.
pub fn parse_timestamp(raw: &str) -> Option<f64> {
    let s = raw.trim().replace(',', ".");
    let mut parts = s.split(':');
    let a = parts.next()?;
    let b = parts.next()?;
    let (h, m, sec_str) = match parts.next() {
        Some(c) => {
            if parts.next().is_some() {
                return None;
            }
            (a.parse::<f64>().ok()?, b.parse::<f64>().ok()?, c)
        }
        None => (0.0, a.parse::<f64>().ok()?, b),
    };
    let sec = sec_str.parse::<f64>().ok()?;
    if !h.is_finite() || !m.is_finite() || !sec.is_finite() || h < 0.0 || m < 0.0 || sec < 0.0 {
        return None;
    }
    Some(h * 3600.0 + m * 60.0 + sec)
}

/// Formats seconds as a WebVTT timestamp `HH:MM:SS.mmm`.
pub fn format_timestamp(secs: f64) -> String {
    let clamped = if secs.is_finite() && secs > 0.0 {
        secs
    } else {
        0.0
    };
    let total_ms = (clamped * 1000.0).round() as u64;
    let ms = total_ms % 1000;
    let total_secs = total_ms / 1000;
    let s = total_secs % 60;
    let total_mins = total_secs / 60;
    let m = total_mins % 60;
    let h = total_mins / 60;
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

/// Extracts `(start_secs, end_secs)` cue intervals from a WebVTT (or SRT) payload.
pub fn parse_vtt_cues(vtt: &str) -> Vec<(f64, f64)> {
    let stripped = vtt.strip_prefix('\u{feff}').unwrap_or(vtt);
    let mut cues = Vec::new();
    for line in stripped.lines() {
        let trimmed = line.trim();
        let Some((left, right)) = trimmed.split_once("-->") else {
            continue;
        };
        let end_tok = right.split_whitespace().next().unwrap_or("");
        if let (Some(start), Some(end)) = (parse_timestamp(left), parse_timestamp(end_tok)) {
            if end > start {
                cues.push((start, end));
            }
        }
    }
    cues
}

/// Rewrites a WebVTT document, shifting every cue timestamp by `t' = t * scale + offset_secs`.
/// Preserves headers, cue IDs, cue settings, and cue text verbatim.
pub fn transform_vtt(vtt: &str, scale: f64, offset_secs: f64) -> String {
    let stripped = vtt.strip_prefix('\u{feff}').unwrap_or(vtt);
    let normalized = stripped.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len() + 32);
    for (idx, line) in normalized.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if let Some((left, right)) = line.split_once("-->") {
            let right_trimmed = right.trim_start();
            let (end_tok, rest) = match right_trimmed.find(char::is_whitespace) {
                Some(pos) => (&right_trimmed[..pos], &right_trimmed[pos..]),
                None => (right_trimmed, ""),
            };
            if let (Some(start), Some(end)) = (parse_timestamp(left), parse_timestamp(end_tok)) {
                let new_start = (start * scale + offset_secs).max(0.0);
                let new_end = (end * scale + offset_secs).max(new_start + 0.05);
                out.push_str(&format_timestamp(new_start));
                out.push_str(" --> ");
                out.push_str(&format_timestamp(new_end));
                out.push_str(rest);
                continue;
            }
        }
        out.push_str(line);
    }
    out
}

/// Converts 8 kHz mono 16-bit little-endian PCM bytes into a 10 Hz (`FRAME_MS = 100`)
/// speech-band activity envelope in `[0.0, 1.0]`.
pub fn pcm_to_speech_activity(pcm: &[u8]) -> Vec<f32> {
    let total_samples = pcm.len() / 2;
    let num_frames = total_samples / SAMPLES_PER_FRAME;
    if num_frames == 0 {
        return Vec::new();
    }

    // 1st-order high-pass (~300 Hz at 8 kHz) + 1st-order low-pass (~3000 Hz at 8 kHz)
    // to isolate vocal energy and suppress sub-bass / rumble.
    let hp_alpha: f32 = 0.81;
    let lp_alpha: f32 = 0.70;
    let mut prev_x = 0.0_f32;
    let mut hp_y = 0.0_f32;
    let mut lp_y = 0.0_f32;

    let mut log_energies = Vec::with_capacity(num_frames);
    for f in 0..num_frames {
        let base = f * SAMPLES_PER_FRAME * 2;
        let mut sum_sq = 0.0_f32;
        for s in 0..SAMPLES_PER_FRAME {
            let idx = base + s * 2;
            let sample = i16::from_le_bytes([pcm[idx], pcm[idx + 1]]) as f32 / 32768.0;
            hp_y = hp_alpha * (hp_y + sample - prev_x);
            prev_x = sample;
            lp_y += lp_alpha * (hp_y - lp_y);
            sum_sq += lp_y * lp_y;
        }
        let rms = (sum_sq / SAMPLES_PER_FRAME as f32).sqrt();
        log_energies.push((rms + 1e-6).ln());
    }

    // Robust normalization using 30th percentile (background floor) and 90th percentile (speech).
    let mut sorted = log_energies.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let floor = sorted[(sorted.len() * 30 / 100).min(sorted.len() - 1)];
    let ceil = sorted[(sorted.len() * 90 / 100).min(sorted.len() - 1)];
    let span = (ceil - floor).max(0.5);

    log_energies
        .into_iter()
        .map(|e| ((e - floor) / span).clamp(0.0, 1.0))
        .collect()
}

/// Rasterizes `(start_secs, end_secs)` intervals onto a 100 ms grid starting at `origin_secs`.
fn rasterize_cues(
    cues: &[(f64, f64)],
    scale: f64,
    origin_secs: f64,
    num_frames: usize,
) -> Vec<f32> {
    let mut grid = vec![0.0_f32; num_frames];
    let frame_secs = FRAME_MS as f64 / 1000.0;
    for &(s, e) in cues {
        let s_scaled = s * scale;
        let e_scaled = e * scale;
        let i0 = ((s_scaled - origin_secs) / frame_secs).floor() as isize;
        let i1 = ((e_scaled - origin_secs) / frame_secs).ceil() as isize;
        if i1 <= 0 || i0 >= num_frames as isize {
            continue;
        }
        let start = i0.max(0) as usize;
        let end = i1.min(num_frames as isize) as usize;
        for slot in &mut grid[start..end] {
            *slot = 1.0;
        }
    }
    grid
}

/// Aligns `cues` against an `activity` envelope (sampled at `FRAME_MS = 100` ms starting at
/// `window_start_secs`), searching offsets in `[-max_shift_secs, +max_shift_secs]` and
/// common cinema/broadcast FPS ratios.
pub fn align_cues_to_activity(
    activity: &[f32],
    window_start_secs: f64,
    cues: &[(f64, f64)],
    max_shift_secs: f64,
) -> Option<SyncAlignment> {
    let n = activity.len();
    if n < 20 || cues.is_empty() {
        return None;
    }

    let frame_secs = FRAME_MS as f64 / 1000.0;
    let max_shift_frames = (max_shift_secs / frame_secs).round().max(1.0) as usize;

    // Mean-center the audio activity vector once.
    let act_mean = activity.iter().copied().sum::<f32>() / n as f32;
    let act_centered: Vec<f32> = activity.iter().map(|&v| v - act_mean).collect();
    let act_norm = act_centered.iter().map(|&v| v * v).sum::<f32>().sqrt();
    if act_norm < 1e-6 {
        return None;
    }

    // Notice the sign convention:
    // If subtitle cue is at `t_sub` and audio speech is at `t_audio`, we want:
    //   t_audio = t_sub * scale + offset_secs
    // So at audio time `t_audio = window_start + i * dt`, the corresponding scaled subtitle time is:
    //   t_sub * scale = window_start + i * dt - offset_secs
    // If `sub_grid` starts at `origin = window_start - max_shift_secs` with length `n + 2 * max_shift_frames`:
    //   sub_grid[k] corresponds to scaled subtitle time `window_start - max_shift_secs + k * dt`.
    // Setting `offset_frames = shift` (in `-max_shift_frames..=+max_shift_frames`):
    //   we compare `activity[i]` with `sub_grid[i + max_shift_frames - shift]`.
    let origin_secs = window_start_secs - (max_shift_frames as f64) * frame_secs;
    let grid_len = n + 2 * max_shift_frames;

    let mut best_unity: Option<SyncAlignment> = None;
    let mut best_other: Option<SyncAlignment> = None;

    for &scale in CANDIDATE_SCALES {
        let sub_grid = rasterize_cues(cues, scale, origin_secs, grid_len);

        // Prefix sums for O(1) window mean and variance of `sub_grid` (values are 0.0 or 1.0, so v^2 == v).
        let mut prefix = vec![0.0_f64; grid_len + 1];
        for i in 0..grid_len {
            prefix[i + 1] = prefix[i] + sub_grid[i] as f64;
        }

        let mut best_corr = f32::NEG_INFINITY;
        let mut best_shift_frames: isize = 0;

        for shift in -(max_shift_frames as isize)..=(max_shift_frames as isize) {
            let start = (max_shift_frames as isize - shift) as usize;
            let sum_s = prefix[start + n] - prefix[start];
            if sum_s < 5.0 || sum_s > (n as f64 - 5.0) {
                continue;
            }
            let mean_s = (sum_s / n as f64) as f32;
            // For binary 0/1 vector, sum((s - mean)^2) = sum_s - sum_s^2 / n.
            let var_s = (sum_s - (sum_s * sum_s) / n as f64).max(0.0);
            let norm_s = (var_s as f32).sqrt();
            if norm_s < 1e-6 {
                continue;
            }

            let slice = &sub_grid[start..start + n];
            let mut dot = 0.0_f32;
            for i in 0..n {
                dot += act_centered[i] * (slice[i] - mean_s);
            }
            let corr = dot / (act_norm * norm_s);
            if corr > best_corr {
                best_corr = corr;
                best_shift_frames = shift;
            }
        }

        if best_corr.is_finite() {
            let candidate = SyncAlignment {
                offset_secs: (best_shift_frames as f64) * frame_secs,
                scale,
                confidence: best_corr,
            };
            if (scale - 1.0).abs() < 1e-9 {
                best_unity = Some(candidate);
            } else if best_other
                .as_ref()
                .is_none_or(|b| candidate.confidence > b.confidence)
            {
                best_other = Some(candidate);
            }
        }
    }

    // Prefer scale == 1.0 unless a framerate-scaled match beats it decisively (+0.03).
    match (best_unity, best_other) {
        (Some(u), Some(o)) if o.confidence > u.confidence + 0.03 => Some(o),
        (Some(u), _) => Some(u),
        (None, Some(o)) => Some(o),
        (None, None) => None,
    }
}

/// Aligns `target_cues` against an already-synced `reference_cues` track (pure Rust, no `ffmpeg`).
pub fn align_cues_to_reference(
    target_cues: &[(f64, f64)],
    reference_cues: &[(f64, f64)],
    max_shift_secs: f64,
) -> Option<SyncAlignment> {
    if target_cues.is_empty() || reference_cues.is_empty() {
        return None;
    }
    let min_t = reference_cues
        .iter()
        .map(|c| c.0)
        .fold(f64::INFINITY, f64::min);
    let max_t = reference_cues
        .iter()
        .map(|c| c.1)
        .fold(0.0_f64, f64::max);
    if !min_t.is_finite() || max_t <= min_t + 5.0 {
        return None;
    }
    let span = (max_t - min_t).min(3600.0);
    let frame_secs = FRAME_MS as f64 / 1000.0;
    let n = (span / frame_secs).ceil() as usize;
    let ref_activity = rasterize_cues(reference_cues, 1.0, min_t, n);
    align_cues_to_activity(&ref_activity, min_t, target_cues, max_shift_secs)
}

/// Chooses an audio analysis window `(start_secs, duration_secs)` around `position_secs`,
/// avoiding the first 60s of studio logos when possible.
pub fn choose_analysis_window(
    position_secs: Option<f64>,
    duration_secs: Option<f64>,
) -> (f64, f64) {
    let dur = duration_secs.filter(|d| d.is_finite() && *d > 0.0);
    let win_len = match dur {
        Some(d) if d < DEFAULT_WINDOW_SECS => d.max(30.0),
        _ => DEFAULT_WINDOW_SECS,
    };

    let mut start = match position_secs.filter(|p| p.is_finite() && *p >= 0.0) {
        Some(pos) if pos > 180.0 => pos - 120.0,
        _ => 60.0,
    };

    if let Some(d) = dur {
        if d <= win_len + 60.0 {
            start = 0.0;
        } else if start + win_len > d {
            start = (d - win_len).max(0.0);
        }
    }
    (start, win_len)
}

/// Runs `ffmpeg` to decode a window of mono 8 kHz 16-bit PCM from `stream_url`.
pub async fn extract_audio_pcm(
    stream_url: &str,
    auth_header: Option<&str>,
    window_start_secs: f64,
    window_dur_secs: f64,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new("ffmpeg");
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .arg("-nostdin")
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error");

    if let Some(auth) = auth_header {
        cmd.arg("-headers").arg(format!("Authorization: {auth}\r\n"));
    }

    if window_start_secs > 0.5 {
        cmd.arg("-ss").arg(format!("{window_start_secs:.2}"));
    }

    cmd.arg("-t")
        .arg(format!("{window_dur_secs:.2}"))
        .arg("-i")
        .arg(stream_url)
        .arg("-vn")
        .arg("-sn")
        .arg("-dn")
        .arg("-ac")
        .arg("1")
        .arg("-ar")
        .arg(SAMPLE_RATE.to_string())
        .arg("-f")
        .arg("s16le")
        .arg("pipe:1");

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("ffmpeg unavailable: {e}"))?;

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "ffmpeg stdout unavailable".to_string())?;

    let read_fut = async move {
        let mut buf = Vec::with_capacity(256 * 1024);
        let mut chunk = [0u8; 16384];
        loop {
            let n = stdout
                .read(&mut chunk)
                .await
                .map_err(|e| format!("ffmpeg read failed: {e}"))?;
            if n == 0 {
                break;
            }
            let remaining = MAX_PCM_BYTES.saturating_sub(buf.len());
            if remaining == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n.min(remaining)]);
        }
        let status = child
            .wait()
            .await
            .map_err(|e| format!("ffmpeg wait failed: {e}"))?;
        if buf.len() < SAMPLES_PER_FRAME * 2 * 20 && !status.success() {
            return Err(format!("ffmpeg exited with status {status}"));
        }
        Ok(buf)
    };

    tokio::time::timeout(timeout, read_fut)
        .await
        .map_err(|_| "Audio analysis timed out".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format_timestamps() {
        assert!((parse_timestamp("00:01:02.345").unwrap() - 62.345).abs() < 1e-6);
        assert!((parse_timestamp("01:02,500").unwrap() - 62.5).abs() < 1e-6);
        assert_eq!(format_timestamp(62.345), "00:01:02.345");
        assert_eq!(format_timestamp(-5.0), "00:00:00.000");
    }

    #[test]
    fn transform_vtt_preserves_structure_and_shifts_cues() {
        let vtt = "WEBVTT\n\n1\n00:00:10.000 --> 00:00:12.500 align:center\nHello\nworld\n\n2\n00:00:20.000 --> 00:00:22.000\nSecond\n";
        let shifted = transform_vtt(vtt, 1.0, 2.5);
        assert!(shifted.contains("00:00:12.500 --> 00:00:15.000 align:center"));
        assert!(shifted.contains("00:00:22.500 --> 00:00:24.500"));
        assert!(shifted.contains("Hello\nworld"));
    }

    #[test]
    fn aligns_constant_offset_accurately() {
        // Synthetic dialogue pattern (non-periodic so cross-correlation has a unique peak).
        let true_cues = vec![
            (65.0, 68.2),
            (71.5, 74.0),
            (83.0, 87.5),
            (92.0, 94.1),
            (108.0, 113.0),
            (119.5, 122.0),
            (134.0, 139.0),
            (151.0, 155.5),
            (168.0, 171.0),
            (185.0, 190.0),
        ];
        // Subtitle is 4.2 seconds early -> needs +4.2s offset.
        let shifted_cues: Vec<(f64, f64)> = true_cues.iter().map(|&(s, e)| (s - 4.2, e - 4.2)).collect();

        let alignment = align_cues_to_reference(&shifted_cues, &true_cues, 30.0).unwrap();
        assert!((alignment.offset_secs - 4.2).abs() <= 0.15, "got {alignment:?}");
        assert!((alignment.scale - 1.0).abs() < 1e-6);
        assert!(alignment.confidence > 0.8);
    }

    #[test]
    fn aligns_fps_drift_accurately() {
        let true_cues = vec![
            (100.0, 103.5),
            (112.0, 116.0),
            (140.0, 144.0),
            (175.0, 180.0),
            (220.0, 224.5),
            (280.0, 285.0),
            (350.0, 355.0),
            (410.0, 414.0),
            (470.0, 476.0),
        ];
        // Subtitle authored for 25 fps played on 23.976 fps video -> needs scale = 25/23.976.
        let scale_inv = 23.976 / 25.0;
        let drifted: Vec<(f64, f64)> = true_cues
            .iter()
            .map(|&(s, e)| (s * scale_inv, e * scale_inv))
            .collect();

        let alignment = align_cues_to_reference(&drifted, &true_cues, 60.0).unwrap();
        assert!(
            (alignment.scale - (25.0 / 23.976)).abs() < 0.002,
            "got {alignment:?}"
        );
        assert!(alignment.confidence > 0.7);
    }

    #[test]
    fn pcm_speech_activity_detects_vocal_bursts() {
        // Generate 4 seconds of 8 kHz PCM: silence, 1 kHz tone (speech band), silence, 1 kHz tone.
        let mut pcm = Vec::with_capacity(SAMPLE_RATE * 4 * 2);
        for i in 0..(SAMPLE_RATE * 4) {
            let t = i as f32 / SAMPLE_RATE as f32;
            let val = if (1.0..2.0).contains(&t) || (3.0..3.5).contains(&t) {
                (2.0 * std::f32::consts::PI * 1000.0 * t).sin() * 12000.0
            } else {
                0.0
            };
            pcm.extend_from_slice(&(val as i16).to_le_bytes());
        }
        let act = pcm_to_speech_activity(&pcm);
        assert_eq!(act.len(), 40);
        // Silence at 0.5s (frame 5) should be low; tone at 1.5s (frame 15) should be high.
        assert!(act[5] < 0.2, "expected low silence, got {}", act[5]);
        assert!(act[15] > 0.8, "expected high speech, got {}", act[15]);
    }
}
