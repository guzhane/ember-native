//! Playback OSD over video (SPEC §5.6): top and bottom scrims, title + sub line + faint
//! file info, progress bar with times, `Ends HH:MM`, one row of capsule buttons (Play/Pause,
//! Stop, Audio, Subtitles, and Channels on live TV), instant audio / subtitle pickers and a
//! quick channel list.
//!
//! The approved mockup has no player screen, so geometry and copy follow skin.ember's
//! player overlay (`xml/Includes_EmberOSD.xml`, `VideoOSD.xml`, `DialogSeekBar.xml`,
//! `scripts/ember_streams.py`, `tools/make_osd_media.py`).
//!
//! The app owns a [`PlaybackState`] inside [`Osd`] and changes it through [`Osd::update`]
//! on every player property change; `draw` depends only on that state (plus tweens).
//!
//! Keys: hidden, OK / Down / Info show the OSD on the buttons, Left / Right / Up show it
//! with the bar focused (one more press seeks), Back stops playback. Visible, Back closes
//! an open picker, else hides the OSD. Up from the buttons focuses the bar (not on live
//! TV), where Left / Right seek ±10 s, escalating to ±30 s on quick repeats. PlayPause and
//! Stop work everywhere. The OSD hides itself after 5 s without input, except while paused
//! or while a picker is open.
//!
//! The Up-next card ([`upnext`]) is part of this screen: see that module for its key
//! ownership and the app's side of the countdown.

use std::time::{Duration, Instant};

use ember_core::color::tokens as c;
use ember_core::{Color, Key, Rect, Tween};
use ember_render::{Align, Fit, ImageReq, Renderer, Weight, CANVAS_H, CANVAS_W};

use crate::widgets::{focus_amount, style, FOCUS_MS, MARGIN};
use crate::{Command, ItemRef, Kind, Outcome, Screen, Source};

#[cfg(test)]
mod tests;
pub mod upnext;

pub use upnext::{UpNextButton, UpNextModel};

/// An OSD icon from `src/osd/icons/osd_<name>.png` (48 px white, drawn at 24 px).
macro_rules! osd_icon {
    ($name:literal) => {
        ImageReq::embedded(
            concat!("osd_", $name),
            include_bytes!(concat!("icons/osd_", $name, ".png")),
            24,
            24,
        )
    };
}

// ---- view model ---------------------------------------------------------------------

/// One audio or subtitle track (mirrors `ember_player::Track`).
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Track {
    /// mpv track id (`aid` / `sid`).
    pub id: i64,
    /// Language code as the container has it (`eng`, `en`, `tur`); empty if unknown.
    pub lang: String,
    /// Track title from the container; may be empty.
    pub title: String,
    /// mpv codec name (`ac3`, `eac3`, `truehd`, `subrip`, `hdmv_pgs_subtitle` ...).
    pub codec: String,
    /// Audio channel count.
    pub channels: Option<u32>,
    pub forced: bool,
    pub hearing_impaired: bool,
    pub selected: bool,
}

/// One entry of the live TV quick channel list.
#[derive(Clone, PartialEq, Debug)]
pub struct Channel {
    pub item: ItemRef,
    pub number: String,
    pub name: String,
    /// Programme on now; empty without guide data.
    pub now: String,
    /// Logo image path or URL; empty for none.
    pub logo: String,
}

/// Everything the OSD shows. The app keeps it current through [`Osd::update`].
#[derive(Clone, PartialEq, Debug, Default)]
pub struct PlaybackState {
    /// Show name for episodes, programme (or channel) for live TV, else the title.
    pub title: String,
    /// "S1 · E7 · Episode title" / "2023 · Drama" / "101 · TRT 1 · 21:00 – 22:00".
    pub subtitle: String,
    /// Faint stream info, e.g. "1080p · Dolby Digital 5.1" (see [`fileinfo_label`]).
    pub fileinfo: String,
    /// Seconds (mpv `time-pos`).
    pub position: f64,
    /// Seconds; 0 if unknown.
    pub duration: f64,
    /// Seconds buffered ahead of `position` (mpv `demuxer-cache-time` - `time-pos`).
    pub cached: f64,
    pub paused: bool,
    pub audio: Vec<Track>,
    pub subtitles: Vec<Track>,
    /// Local wall clock, seconds since midnight (top-right clock and `Ends`).
    pub clock: u32,
    pub live: bool,
    /// Live TV: end of the current programme, seconds since midnight.
    pub live_end: Option<u32>,
    /// Live TV: the quick channel list and the index of the playing channel in it.
    pub channels: Vec<Channel>,
    pub current_channel: usize,
    /// The subtitles picker offers "Find subtitles" (Jellyfin movie / episode, Bazarr set up).
    pub can_find_subtitles: bool,
    /// A Bazarr search for the playing item is running.
    pub finding_subtitles: bool,
    /// Short status line from the last subtitle search, shown as a pill until the app clears it.
    pub subtitle_notice: String,
    /// The Up-next card; `Some` while it shows (see [`upnext`]).
    pub up_next: Option<UpNextModel>,
}

// ---- labels (pure, unit-tested) -----------------------------------------------------

/// "h:mm:ss" (or "m:ss" when `long` is false).
pub fn fmt_time(secs: f64, long: bool) -> String {
    let s = secs.max(0.0).round() as u64;
    if long {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// "HH:MM" (24 h) for seconds since midnight; wraps past midnight.
pub fn fmt_clock(secs: u32) -> String {
    let s = secs % 86_400;
    format!("{:02}:{:02}", s / 3600, s / 60 % 60)
}

/// English language name for common ISO 639-1/-2 codes; other codes are upper-cased.
pub fn language_name(code: &str) -> String {
    let code = code.trim().to_ascii_lowercase();
    let name = match code.as_str() {
        "" | "und" | "unk" | "mis" | "zxx" => return String::new(),
        "en" | "eng" => "English",
        "tr" | "tur" => "Turkish",
        "de" | "ger" | "deu" => "German",
        "fr" | "fre" | "fra" => "French",
        "es" | "spa" => "Spanish",
        "it" | "ita" => "Italian",
        "pt" | "por" => "Portuguese",
        "nl" | "dut" | "nld" => "Dutch",
        "sv" | "swe" => "Swedish",
        "no" | "nor" | "nob" => "Norwegian",
        "da" | "dan" => "Danish",
        "fi" | "fin" => "Finnish",
        "pl" | "pol" => "Polish",
        "cs" | "cze" | "ces" => "Czech",
        "hu" | "hun" => "Hungarian",
        "el" | "gre" | "ell" => "Greek",
        "ru" | "rus" => "Russian",
        "uk" | "ukr" => "Ukrainian",
        "ar" | "ara" => "Arabic",
        "he" | "heb" => "Hebrew",
        "fa" | "per" | "fas" => "Persian",
        "hi" | "hin" => "Hindi",
        "ja" | "jpn" => "Japanese",
        "ko" | "kor" => "Korean",
        "zh" | "chi" | "zho" => "Chinese",
        "th" | "tha" => "Thai",
        _ => return code.to_ascii_uppercase(),
    };
    name.to_string()
}

/// Display name of an mpv codec (wording as in the skin's `EmberOSDCodec`).
pub fn codec_name(codec: &str) -> String {
    let c = codec.trim().to_ascii_lowercase();
    let name = match c.as_str() {
        "" => return String::new(),
        "ac3" => "Dolby Digital",
        "eac3" | "eac3_ddp_atmos" => "Dolby Digital+",
        "truehd" | "truehd_atmos" | "mlp" => "Dolby TrueHD",
        "dtshd_ma" | "dts-hd ma" => "DTS-HD MA",
        "dtshd_hra" => "DTS-HD HRA",
        "dts" | "dca" => "DTS",
        "aac" => "AAC",
        "flac" => "FLAC",
        "opus" => "Opus",
        "mp3" => "MP3",
        "vorbis" => "Vorbis",
        "subrip" | "srt" => "SRT",
        "ass" => "ASS",
        "ssa" => "SSA",
        "hdmv_pgs_subtitle" | "pgs" => "PGS",
        "dvd_subtitle" | "dvdsub" => "VobSub",
        "webvtt" => "WebVTT",
        "mov_text" => "Text",
        _ if c.starts_with("pcm") => "PCM",
        _ => return c.to_ascii_uppercase(),
    };
    name.to_string()
}

/// "5.1" for 6 channels etc.; `None` for counts without a common name.
pub fn channels_name(ch: Option<u32>) -> Option<&'static str> {
    match ch? {
        1 => Some("1.0"),
        2 => Some("2.0"),
        6 => Some("5.1"),
        8 => Some("7.1"),
        _ => None,
    }
}

/// Picker row for track number `n` (1-based): "English · Dolby Digital 5.1 · Commentary",
/// "Track 2 · SRT · Forced" (same rules as the skin's `ember_streams.py`).
pub fn track_label(t: &Track, n: usize, audio: bool) -> String {
    let lang = language_name(&t.lang);
    let first = if lang.is_empty() {
        format!("Track {n}")
    } else {
        lang
    };
    let mut fmt = codec_name(&t.codec);
    if audio {
        if let Some(ch) = channels_name(t.channels) {
            fmt = format!("{fmt} {ch}").trim().to_string();
        }
    }
    let mut parts = vec![first];
    if !fmt.is_empty() {
        parts.push(fmt);
    }
    let name = t.title.trim();
    let codec_up = t.codec.to_ascii_uppercase();
    if !name.is_empty()
        && !name.eq_ignore_ascii_case(&parts[0])
        && !(!t.codec.is_empty() && name.to_ascii_uppercase().contains(&codec_up))
    {
        parts.push(name.to_string());
    }
    if t.forced {
        parts.push("Forced".into());
    }
    if t.hearing_impaired {
        parts.push("SDH".into());
    }
    parts.join(" · ")
}

/// File info line: "1080p · HDR10 · Dolby Digital 5.1". `height` is the video height,
/// `hdr` an already-worded HDR type ("HDR10", "Dolby Vision") or empty.
pub fn fileinfo_label(
    height: Option<u32>,
    hdr: &str,
    audio_codec: &str,
    channels: Option<u32>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    match height {
        Some(h) if h >= 1600 => parts.push("4K".into()),
        Some(h) if h >= 1000 => parts.push("1080p".into()),
        Some(h) if h >= 700 => parts.push("720p".into()),
        Some(h) if h > 0 => parts.push("SD".into()),
        _ => {}
    }
    if !hdr.is_empty() {
        parts.push(hdr.to_string());
    }
    let codec = codec_name(audio_codec);
    if !codec.is_empty() {
        match channels_name(channels) {
            Some(ch) => parts.push(format!("{codec} {ch}")),
            None => parts.push(codec),
        }
    }
    parts.join(" · ")
}

// ---- screen -------------------------------------------------------------------------

/// Auto-hide after this long without input.
const HIDE_AFTER: Duration = Duration::from_secs(5);
/// The seek offset label and the optimistic bar position live this long after a press.
const SEEK_HOLD: Duration = Duration::from_secs(3);
/// Presses closer than this in one direction count as holding / repeating.
const SEEK_REPEAT: Duration = Duration::from_millis(700);
/// Quick presses in a row before the step grows from 10 s to 30 s.
const SEEK_ESCALATE_AT: u32 = 3;
const FADE_IN_MS: u64 = 200;
const FADE_OUT_MS: u64 = 150;

// Geometry (skin px, from Includes_EmberOSD.xml / VideoOSD.xml).
const BAR_X: f32 = MARGIN;
const BAR_W: f32 = CANVAS_W - 2.0 * MARGIN;
const BAR_TOP: f32 = 846.0;
const TIMES_TOP: f32 = 870.0;
const BTN_TOP: f32 = 950.0;
const BTN_H: f32 = 48.0;
const BTN_GAP: f32 = 14.0;
const PANEL_BOTTOM: f32 = BTN_TOP - 24.0;
const PICKER_ROWS: usize = 8;
const CHANNEL_ROWS: usize = 7;
// Subtitle notice pill, top left (the clock sits top right).
const NOTICE_TOP: f32 = 52.0;
const NOTICE_H: f32 = 52.0;
const NOTICE_PAD: f32 = 24.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Button {
    PlayPause,
    Stop,
    Audio,
    Subtitles,
    Channels,
}

impl Button {
    /// Skin widths (EmberOSDItems).
    fn width(self) -> f32 {
        match self {
            Button::PlayPause => 144.0,
            Button::Stop => 128.0,
            Button::Audio => 140.0,
            Button::Subtitles => 172.0,
            Button::Channels => 176.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Focus {
    Bar,
    Button(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PickerKind {
    Audio,
    Subtitles,
    Channels,
}

#[derive(Clone, Debug)]
struct Picker {
    kind: PickerKind,
    /// Index of the button that opened it.
    opener: usize,
    focus: usize,
    prev: usize,
    anim: Tween,
    /// First visible row.
    top: usize,
}

#[derive(Clone, Debug)]
struct Seek {
    /// Optimistic position until the player reports one close to it.
    target: Option<f64>,
    /// Sum of the steps since the label appeared (the amber "+0:30").
    offset: f64,
    dir: f64,
    streak: u32,
    last: Instant,
}

/// Strings and bar positions derived from the state; recomputed on every change, so draw
/// only formats nothing, and `update` can tell whether anything visible changed.
#[derive(Clone, PartialEq, Debug, Default)]
struct Derived {
    title: String,
    subtitle: String,
    fileinfo: String,
    clock: String,
    elapsed: String,
    total: String,
    remaining: String,
    ends: String,
    /// "Paused" / seek offset; `state_accent` draws it amber.
    state: String,
    state_accent: bool,
    paused: bool,
    live: bool,
    /// Played and cached fractions of the bar, rounded to whole bar pixels.
    played: f32,
    cached: f32,
    audio: Vec<String>,
    subs: Vec<String>,
    /// Which picker rows carry the check mark.
    selected: Vec<bool>,
    current_channel: usize,
    can_find_subtitles: bool,
    finding_subtitles: bool,
    subtitle_notice: String,
}

pub struct Osd {
    st: PlaybackState,
    d: Derived,
    visible: bool,
    fade: Tween,
    focus: Focus,
    prev_focus: Focus,
    focus_anim: Tween,
    /// Button focused before moving up to the bar.
    last_button: usize,
    picker: Option<Picker>,
    seek: Option<Seek>,
    last_input: Instant,
    /// Set when the player resumes through `update` (no clock there); `tick` restarts
    /// the idle timer.
    restart_idle: bool,
    card: upnext::Card,
}

impl Osd {
    /// A hidden OSD for `state`; call [`Osd::show`] to bring it up.
    pub fn new(state: PlaybackState, now: Instant) -> Self {
        let mut osd = Osd {
            st: state,
            d: Derived::default(),
            visible: false,
            fade: Tween::fixed(0.0, now),
            focus: Focus::Button(0),
            prev_focus: Focus::Button(0),
            focus_anim: Tween::fixed(1.0, now),
            last_button: 0,
            picker: None,
            seek: None,
            last_input: now,
            restart_idle: false,
            card: upnext::Card::new(now),
        };
        osd.refresh();
        osd
    }

    pub fn state(&self) -> &PlaybackState {
        &self.st
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    /// Change the view model (position, pause, tracks, clock ...). Returns true when the
    /// visible picture changed and a redraw is needed: never while hidden, and position
    /// updates only when a time label or a bar pixel moves.
    pub fn update(&mut self, f: impl FnOnce(&mut PlaybackState)) -> bool {
        let was_paused = self.st.paused;
        let up_next_before = self.st.up_next.clone();
        f(&mut self.st);
        self.up_next_changed(&up_next_before);
        if was_paused && !self.st.paused {
            // Resumed elsewhere: the idle timer restarts at the next tick.
            self.restart_idle = true;
        }
        if let Some(seek) = &mut self.seek {
            if seek
                .target
                .is_some_and(|t| (self.st.position - t).abs() < 1.5)
            {
                seek.target = None;
            }
        }
        self.clamp_after_update();
        let before = self.d.clone();
        let channels_before = self.picker.is_some().then(|| self.st.channels.clone());
        self.refresh();
        let changed = match &self.picker {
            // An open picker covers the times; only what it shows matters.
            Some(_) => {
                self.d.audio != before.audio
                    || self.d.subs != before.subs
                    || self.d.selected != before.selected
                    || self.d.clock != before.clock
                    || self.d.current_channel != before.current_channel
                    || self.d.can_find_subtitles != before.can_find_subtitles
                    || self.d.finding_subtitles != before.finding_subtitles
                    || self.d.subtitle_notice != before.subtitle_notice
                    || channels_before.as_ref() != Some(&self.st.channels)
            }
            None => self.d != before,
        };
        // The notice pill is drawn even while the OSD is hidden, so its changes always redraw.
        let notice_changed = self.d.subtitle_notice != before.subtitle_notice;
        // So is the Up-next card (its countdown ticks while the OSD is hidden).
        let card_changed = self.st.up_next != up_next_before;
        ((self.visible || self.fade.target() > 0.0 || notice_changed) && changed) || card_changed
    }

    /// Replace the whole view model (a new item started). Same return as [`Osd::update`].
    pub fn set_state(&mut self, state: PlaybackState) -> bool {
        self.seek = None;
        self.update(|s| *s = state)
    }

    /// Bring the OSD up with the default focus (Play/Pause).
    pub fn show(&mut self, now: Instant) {
        self.show_with(Focus::Button(0), now);
    }

    pub fn hide(&mut self, now: Instant) {
        self.visible = false;
        self.picker = None;
        self.fade.go(0.0, now, FADE_OUT_MS);
    }

    fn show_with(&mut self, focus: Focus, now: Instant) {
        self.last_input = now;
        if !self.visible {
            self.visible = true;
            self.fade.go(1.0, now, FADE_IN_MS);
            self.focus = focus;
            self.prev_focus = focus;
            self.focus_anim = Tween::fixed(1.0, now);
            if let Focus::Button(i) = focus {
                self.last_button = i;
            }
        }
    }

    pub fn buttons(&self) -> Vec<Button> {
        let mut b = vec![Button::PlayPause, Button::Stop, Button::Audio];
        if !self.st.live || !self.st.subtitles.is_empty() {
            b.push(Button::Subtitles);
        }
        if self.st.live {
            b.push(Button::Channels);
        }
        b
    }

    pub fn focus(&self) -> Focus {
        self.focus
    }

    /// The open picker and its focused row.
    pub fn picker(&self) -> Option<(PickerKind, usize)> {
        self.picker.as_ref().map(|p| (p.kind, p.focus))
    }

    fn seekable(&self) -> bool {
        !self.st.live && self.st.duration > 0.0
    }

    fn display_pos(&self) -> f64 {
        self.seek
            .as_ref()
            .and_then(|s| s.target)
            .unwrap_or(self.st.position)
    }

    fn clamp_after_update(&mut self) {
        let n = self.buttons().len();
        if let Focus::Button(i) = self.focus {
            if i >= n {
                self.set_focus(Focus::Button(n - 1), None);
            }
        }
        if self.focus == Focus::Bar && self.st.live {
            self.set_focus(Focus::Button(self.last_button.min(n - 1)), None);
        }
        if let Some(kind) = self.picker.as_ref().map(|p| p.kind) {
            let len = self.picker_len(kind);
            if len == 0 {
                self.picker = None;
            } else if let Some(p) = &mut self.picker {
                let rows = if kind == PickerKind::Channels {
                    CHANNEL_ROWS
                } else {
                    PICKER_ROWS
                };
                p.focus = p.focus.min(len - 1);
                p.prev = p.prev.min(len - 1);
                p.top = p.top.min(len.saturating_sub(rows)).min(p.focus);
            }
        }
    }

    fn refresh(&mut self) {
        let st = &self.st;
        let pos = self.display_pos();
        let long = st.duration >= 3600.0 || pos >= 3600.0;
        let (played, cached) = if st.duration > 0.0 {
            let p = (pos / st.duration).clamp(0.0, 1.0) as f32;
            let c = ((pos + st.cached.max(0.0)) / st.duration).clamp(0.0, 1.0) as f32;
            (p, c)
        } else {
            (0.0, 0.0)
        };
        let has_dur = st.duration > 0.0 && !st.live;
        let ends_at = if st.live {
            st.live_end
        } else if has_dur {
            Some(st.clock + (st.duration - pos).max(0.0).round() as u32)
        } else {
            None
        };
        let (state, state_accent) = match &self.seek {
            Some(s) if s.offset.abs() >= 0.5 => {
                let sign = if s.offset < 0.0 { "\u{2212}" } else { "+" };
                (format!("{sign}{}", fmt_time(s.offset.abs(), false)), true)
            }
            _ if st.paused => ("Paused".to_string(), false),
            _ => (String::new(), false),
        };
        self.d = Derived {
            title: st.title.clone(),
            subtitle: st.subtitle.clone(),
            fileinfo: st.fileinfo.clone(),
            clock: fmt_clock(st.clock),
            elapsed: fmt_time(pos, long),
            total: if has_dur {
                fmt_time(st.duration, long)
            } else {
                String::new()
            },
            remaining: if has_dur {
                format!("\u{2212}{}", fmt_time(st.duration - pos, long))
            } else {
                String::new()
            },
            ends: ends_at
                .map(|e| format!("Ends {}", fmt_clock(e)))
                .unwrap_or_default(),
            state,
            state_accent,
            paused: st.paused,
            live: st.live,
            // Quantised to bar pixels so sub-pixel position changes compare equal.
            played: (played * BAR_W).round() / BAR_W,
            cached: (cached * BAR_W).round() / BAR_W,
            audio: st
                .audio
                .iter()
                .enumerate()
                .map(|(i, t)| track_label(t, i + 1, true))
                .collect(),
            subs: std::iter::once("Off".to_string())
                .chain(
                    st.subtitles
                        .iter()
                        .enumerate()
                        .map(|(i, t)| track_label(t, i + 1, false)),
                )
                .collect(),
            selected: st
                .audio
                .iter()
                .chain(&st.subtitles)
                .map(|t| t.selected)
                .collect(),
            current_channel: st.current_channel,
            can_find_subtitles: st.can_find_subtitles,
            finding_subtitles: st.finding_subtitles,
            subtitle_notice: st.subtitle_notice.clone(),
        };
    }

    fn set_focus(&mut self, f: Focus, now: Option<Instant>) {
        if f == self.focus {
            return;
        }
        self.prev_focus = self.focus;
        self.focus = f;
        if let Focus::Button(i) = f {
            self.last_button = i;
        }
        match now {
            Some(now) => self.focus_anim.restart(0.0, 1.0, now, FOCUS_MS),
            None => self.focus_anim = Tween::fixed(1.0, Instant::now()),
        }
    }

    fn hide_deadline(&self) -> Option<Instant> {
        (self.visible && self.picker.is_none() && !self.st.paused)
            .then_some(self.last_input + HIDE_AFTER)
    }

    fn seek_by(&mut self, dir: f64, now: Instant) -> Outcome {
        if !self.seekable() {
            return Outcome::Consumed;
        }
        let pos = self.display_pos();
        let (streak, offset) = match &self.seek {
            Some(s) => {
                let quick = s.dir == dir && now.saturating_duration_since(s.last) <= SEEK_REPEAT;
                (if quick { s.streak + 1 } else { 1 }, s.offset)
            }
            None => (1, 0.0),
        };
        let step = if streak >= SEEK_ESCALATE_AT {
            30.0
        } else {
            10.0
        };
        let target = (pos + dir * step).clamp(0.0, self.st.duration);
        let delta = target - pos;
        if delta.abs() < 0.01 {
            return Outcome::Consumed;
        }
        self.seek = Some(Seek {
            target: Some(target),
            offset: offset + delta,
            dir,
            streak,
            last: now,
        });
        self.refresh();
        Outcome::Command(Command::SeekRelative(delta))
    }

    fn toggle_pause(&mut self) -> Outcome {
        self.st.paused = !self.st.paused;
        self.refresh();
        Outcome::Command(Command::TogglePause)
    }

    fn picker_len(&self, kind: PickerKind) -> usize {
        match kind {
            PickerKind::Audio => self.st.audio.len(),
            PickerKind::Subtitles => {
                1 + self.st.subtitles.len() + usize::from(self.st.can_find_subtitles)
            }
            PickerKind::Channels => self.st.channels.len(),
        }
    }

    /// Index of the "Find subtitles" action row, present only when a search is possible.
    fn find_row(&self) -> Option<usize> {
        self.st
            .can_find_subtitles
            .then_some(1 + self.st.subtitles.len())
    }

    fn open_picker(&mut self, kind: PickerKind, opener: usize, now: Instant) -> Outcome {
        let len = self.picker_len(kind);
        if len == 0 {
            return Outcome::Consumed;
        }
        let focus = match kind {
            PickerKind::Audio => self.st.audio.iter().position(|t| t.selected).unwrap_or(0),
            PickerKind::Subtitles => self
                .st
                .subtitles
                .iter()
                .position(|t| t.selected)
                .map_or(0, |i| i + 1),
            PickerKind::Channels => self.st.current_channel.min(len - 1),
        };
        let rows = if kind == PickerKind::Channels {
            CHANNEL_ROWS
        } else {
            PICKER_ROWS
        };
        let top = focus.saturating_sub(rows / 2).min(len.saturating_sub(rows));
        self.picker = Some(Picker {
            kind,
            opener,
            focus,
            prev: focus,
            anim: Tween::fixed(1.0, now),
            top,
        });
        Outcome::Changed
    }

    fn activate(&mut self, i: usize, now: Instant) -> Outcome {
        match self.buttons().get(i) {
            Some(Button::PlayPause) => self.toggle_pause(),
            Some(Button::Stop) => Outcome::Command(Command::Stop),
            Some(Button::Audio) => self.open_picker(PickerKind::Audio, i, now),
            Some(Button::Subtitles) => self.open_picker(PickerKind::Subtitles, i, now),
            Some(Button::Channels) => self.open_picker(PickerKind::Channels, i, now),
            None => Outcome::Consumed,
        }
    }

    fn picker_key(&mut self, key: Key, now: Instant) -> Outcome {
        let Some(p) = self.picker.clone() else {
            return Outcome::Consumed;
        };
        let len = self.picker_len(p.kind);
        let rows = if p.kind == PickerKind::Channels {
            CHANNEL_ROWS
        } else {
            PICKER_ROWS
        };
        let move_to = |this: &mut Self, f: usize| {
            let pk = this.picker.as_mut().unwrap();
            pk.prev = pk.focus;
            pk.focus = f;
            pk.anim.restart(0.0, 1.0, now, FOCUS_MS);
            if f < pk.top {
                pk.top = f;
            } else if f >= pk.top + rows {
                pk.top = f + 1 - rows;
            }
            Outcome::Changed
        };
        match key {
            Key::Back => {
                self.picker = None;
                Outcome::Changed
            }
            Key::Up if p.focus > 0 => move_to(self, p.focus - 1),
            Key::Down if p.focus + 1 < len => move_to(self, p.focus + 1),
            Key::Ok => {
                self.picker = None;
                if p.kind == PickerKind::Subtitles && Some(p.focus) == self.find_row() {
                    // A search already running is not started twice.
                    if self.st.finding_subtitles {
                        self.refresh();
                        return Outcome::Changed;
                    }
                    self.st.finding_subtitles = true;
                    self.refresh();
                    return Outcome::Command(Command::FindSubtitles);
                }
                let cmd = match p.kind {
                    PickerKind::Audio => {
                        let id = self.st.audio[p.focus].id;
                        for t in &mut self.st.audio {
                            t.selected = t.id == id;
                        }
                        Command::SetAudioTrack(id)
                    }
                    PickerKind::Subtitles => {
                        let id = p.focus.checked_sub(1).map(|i| self.st.subtitles[i].id);
                        for t in &mut self.st.subtitles {
                            t.selected = Some(t.id) == id;
                        }
                        Command::SetSubtitleTrack(id)
                    }
                    PickerKind::Channels => {
                        self.st.current_channel = p.focus;
                        Command::ZapChannel(self.st.channels[p.focus].item.clone())
                    }
                };
                self.refresh();
                Outcome::Command(cmd)
            }
            _ => Outcome::Consumed,
        }
    }

    // ---- drawing --------------------------------------------------------------------

    fn draw_info(&self, r: &mut Renderer) {
        let d = &self.d;
        r.label(
            Rect::new(MARGIN, 700.0, 1500.0, 70.0),
            &d.title,
            &style(Weight::Bold, 52.0, c::TEXT),
            Align::Left,
        );
        // Sub line, then the file info faint (one run, so an empty sub line leaves no gap).
        let line = Rect::new(MARGIN, 784.0, BAR_W, 36.0);
        let sub_st = style(Weight::Regular, 24.0, c::TEXT2);
        let mut x = line.x;
        if !d.subtitle.is_empty() {
            x += r.label(line, &d.subtitle, &sub_st, Align::Left) + r.measure("    ", &sub_st);
        }
        if !d.fileinfo.is_empty() && x < line.right() {
            let rest = Rect::new(x, line.y, line.right() - x, line.h);
            r.label(
                rest,
                &d.fileinfo,
                &style(Weight::Regular, 24.0, c::DIM),
                Align::Left,
            );
        }

        let times = Rect::new(MARGIN, TIMES_TOP, 800.0, 36.0);
        if d.live {
            // No seek bar on live TV: a LIVE marker where the times would be.
            let dot = Rect::new(times.x, times.y + 13.0, 10.0, 10.0);
            r.fill(dot, 5.0, c::LIVE);
            let st = style(Weight::SemiBold, 24.0, c::LIVE).tracking(1.5);
            r.label(
                Rect::new(times.x + 20.0, times.y, 200.0, times.h),
                "LIVE",
                &st,
                Align::Left,
            );
        } else {
            self.draw_bar(r);
            let st = style(Weight::Medium, 24.0, c::TEXT2);
            let w = r.label(times, &d.elapsed, &st, Align::Left);
            if !d.total.is_empty() {
                let rest = Rect::new(times.x + w, times.y, times.w - w, times.h);
                r.label(
                    rest,
                    &format!(" / {}", d.total),
                    &st.color(c::DIM),
                    Align::Left,
                );
            }
        }

        // Right of the times: state, remaining, ends (right to left, 28 apart).
        let mut right = CANVAS_W - MARGIN;
        let parts = [
            (&d.ends, c::DIM),
            (&d.remaining, c::MUTED),
            (&d.state, if d.state_accent { c::ACCENT } else { c::MUTED }),
        ];
        for (text, color) in parts {
            if text.is_empty() {
                continue;
            }
            let st = style(Weight::Regular, 22.0, color);
            let w = r.measure(text, &st);
            r.label(
                Rect::new(right - w - 1.0, TIMES_TOP, w + 2.0, 36.0),
                text,
                &st,
                Align::Right,
            );
            right -= w + 28.0;
        }
    }

    fn draw_bar(&self, r: &mut Renderer) {
        let d = &self.d;
        let track = Rect::new(BAR_X, BAR_TOP + 5.0, BAR_W, 6.0);
        r.fill(track, 3.0, c::BAR);
        if d.cached > d.played {
            r.fill_clipped(
                Rect::new(track.x, track.y, track.w * d.cached, track.h),
                track,
                3.0,
                c::PROG,
            );
        }
        if d.played > 0.0 {
            r.fill_clipped(
                Rect::new(track.x, track.y, track.w * d.played, track.h),
                track,
                3.0,
                c::ACCENT,
            );
        }
        // Nib: big while the bar has focus, small while a seek is settling.
        let size = if self.focus == Focus::Bar && self.picker.is_none() {
            24.0
        } else if self.seek.is_some() {
            16.0
        } else {
            0.0
        };
        if size > 0.0 {
            let cx = track.x + track.w * d.played;
            let cy = track.y + track.h / 2.0;
            let outer = size * 9.0 / 24.0;
            let inner = size * 7.0 / 24.0;
            r.fill(
                Rect::new(cx - outer, cy - outer, outer * 2.0, outer * 2.0),
                outer,
                c::INK.fade(0.35),
            );
            r.fill(
                Rect::new(cx - inner, cy - inner, inner * 2.0, inner * 2.0),
                inner,
                Color::WHITE,
            );
        }
    }

    /// Button rects in row order.
    fn button_rects(&self) -> Vec<(Button, Rect)> {
        let mut x = MARGIN;
        self.buttons()
            .into_iter()
            .map(|b| {
                let rect = Rect::new(x, BTN_TOP, b.width(), BTN_H);
                x += b.width() + BTN_GAP;
                (b, rect)
            })
            .collect()
    }

    fn draw_buttons(&self, r: &mut Renderer, now: Instant) {
        for (i, (b, rect)) in self.button_rects().into_iter().enumerate() {
            let target = Focus::Button(i);
            let opener = self.picker.as_ref().is_some_and(|p| p.opener == i);
            let amount = if self.picker.is_some() {
                0.0
            } else {
                focus_amount(
                    &self.focus,
                    &self.prev_focus,
                    &target,
                    &self.focus_anim,
                    now,
                )
            };
            r.fill(
                rect,
                BTN_H / 2.0,
                if opener { c::BTN_FOCUS } else { c::PILL },
            );
            if amount > 0.0 {
                r.fill(rect, BTN_H / 2.0, c::PILL_ON.fade(amount));
            }
            let ink = if amount > 0.5 {
                c::INK
            } else if opener {
                Color::WHITE
            } else {
                c::TEXT2
            };
            let icon = match b {
                Button::PlayPause if self.st.paused => osd_icon!("play"),
                Button::PlayPause => osd_icon!("pause"),
                Button::Stop => osd_icon!("stop"),
                Button::Audio => osd_icon!("audio"),
                Button::Subtitles => osd_icon!("subs"),
                Button::Channels => osd_icon!("channels"),
            };
            r.image(
                &icon,
                Rect::new(rect.x + 22.0, rect.y + 12.0, 24.0, 24.0),
                0.0,
                ink,
            );
            let label = match b {
                Button::PlayPause if self.st.paused => "Play",
                Button::PlayPause => "Pause",
                Button::Stop => "Stop",
                Button::Audio => "Audio",
                Button::Subtitles => "Subtitles",
                Button::Channels => "Channels",
            };
            let st = style(Weight::Medium, 22.0, ink);
            r.label(
                Rect::new(rect.x + 58.0, rect.y, rect.w - 66.0, rect.h),
                label,
                &st,
                Align::Left,
            );
        }
        if self.focus == Focus::Bar && self.picker.is_none() {
            let hint = Rect::new(CANVAS_W - MARGIN - 600.0, BTN_TOP, 600.0, BTN_H);
            r.label(
                hint,
                "Left / Right to seek",
                &style(Weight::Regular, 22.0, c::MUTED),
                Align::Right,
            );
        }
    }

    /// Status pill for the last subtitle search, top left. Drawn whether or not the OSD is up,
    /// so a result that arrives while the OSD is hidden still shows.
    fn draw_notice(&self, r: &mut Renderer) {
        let text = &self.d.subtitle_notice;
        if text.is_empty() {
            return;
        }
        let st = style(Weight::Medium, 24.0, c::TEXT);
        let w = r.measure(text, &st);
        let pill = Rect::new(MARGIN, NOTICE_TOP, w + 2.0 * NOTICE_PAD, NOTICE_H);
        r.fill(pill, NOTICE_H / 2.0, c::DIM_BG);
        r.label(
            Rect::new(pill.x + NOTICE_PAD, pill.y, w + 1.0, pill.h),
            text,
            &st,
            Align::Left,
        );
    }

    fn draw_picker(&self, r: &mut Renderer, p: &Picker, now: Instant) {
        let channels = p.kind == PickerKind::Channels;
        let len = self.picker_len(p.kind);
        let (rows, row_h, w) = if channels {
            (CHANNEL_ROWS, 84.0, 720.0)
        } else {
            (PICKER_ROWS, 60.0, 640.0)
        };
        let shown = len.min(rows);
        let (header, pad) = (68.0, 12.0);
        let h = header + shown as f32 * row_h + pad;
        let opener_x = self
            .button_rects()
            .get(p.opener)
            .map_or(MARGIN, |(_, r)| r.x);
        let x = opener_x.min(CANVAS_W - MARGIN - w);
        let panel = Rect::new(x, PANEL_BOTTOM - h, w, h);
        r.fill(panel, 20.0, c::DIM_BG);
        let title = match p.kind {
            PickerKind::Audio => "Audio",
            PickerKind::Subtitles => "Subtitles",
            PickerKind::Channels => "Channels",
        };
        let head = Rect::new(panel.x + 32.0, panel.y + 8.0, w - 64.0, header - 8.0);
        r.label(
            head,
            title,
            &style(Weight::SemiBold, 26.0, c::TEXT),
            Align::Left,
        );

        // Number column as wide as the widest channel number (5-digit numbers exist), so
        // it never truncates and doesn't shift while scrolling.
        let num_style = style(Weight::SemiBold, 22.0, c::MUTED);
        let num_w = if channels {
            self.st
                .channels
                .iter()
                .map(|ch| r.measure(&ch.number, &num_style))
                .fold(40.0_f32, f32::max)
                .ceil()
        } else {
            0.0
        };
        for (slot, i) in (p.top..(p.top + shown).min(len)).enumerate() {
            let row = Rect::new(
                panel.x + pad,
                panel.y + header + slot as f32 * row_h,
                w - 2.0 * pad,
                row_h - 4.0,
            );
            let amount = focus_amount(&p.focus, &p.prev, &i, &p.anim, now);
            if amount > 0.0 {
                r.fill(row, 12.0, c::PILL_ON.fade(amount));
            }
            let focused = amount > 0.5;
            let action = p.kind == PickerKind::Subtitles && Some(i) == self.find_row();
            let selected = match p.kind {
                PickerKind::Audio => self.st.audio[i].selected,
                PickerKind::Subtitles if i == 0 => !self.st.subtitles.iter().any(|t| t.selected),
                // The action row is never checked.
                PickerKind::Subtitles if action => false,
                PickerKind::Subtitles => self.st.subtitles[i - 1].selected,
                PickerKind::Channels => i == self.d.current_channel,
            };
            let color = if focused {
                c::INK
            } else if selected || action {
                c::ACCENT
            } else {
                c::TEXT2
            };
            let weight = if focused || selected || action {
                Weight::SemiBold
            } else {
                Weight::Medium
            };
            if action {
                let label = if self.st.finding_subtitles {
                    "Searching subtitles…"
                } else {
                    "Find subtitles"
                };
                let text = Rect::new(row.x + 20.0, row.y, row.w - 72.0, row.h);
                r.label(text, label, &style(weight, 24.0, color), Align::Left);
            } else if channels {
                let ch = &self.st.channels[i];
                let num = Rect::new(row.x + 20.0, row.y, num_w + 1.0, row.h);
                r.label(
                    num,
                    &ch.number,
                    &num_style.color(if focused { c::INK } else { c::MUTED }),
                    Align::Left,
                );
                let logo_x = (row.x + 80.0).max(num.right() + 14.0);
                let logo = Rect::new(logo_x, row.y + (row.h - 48.0) / 2.0, 72.0, 48.0);
                if !ch.logo.is_empty() {
                    r.image_in(
                        &ImageReq::file(&ch.logo, 72, 48, Fit::Contain),
                        logo,
                        0.5,
                        0.5,
                        Color::WHITE,
                    );
                }
                let tx = logo.right() + 20.0;
                let tw = row.right() - tx - 52.0;
                if ch.now.is_empty() {
                    r.label(
                        Rect::new(tx, row.y, tw, row.h),
                        &ch.name,
                        &style(weight, 24.0, color),
                        Align::Left,
                    );
                } else {
                    r.label(
                        Rect::new(tx, row.y + 8.0, tw, 34.0),
                        &ch.name,
                        &style(weight, 24.0, color),
                        Align::Left,
                    );
                    let now_c = if focused { c::INK } else { c::DIM };
                    r.label(
                        Rect::new(tx, row.y + 42.0, tw, 28.0),
                        &ch.now,
                        &style(Weight::Regular, 20.0, now_c),
                        Align::Left,
                    );
                }
            } else {
                let labels = if p.kind == PickerKind::Audio {
                    &self.d.audio
                } else {
                    &self.d.subs
                };
                let text = Rect::new(row.x + 20.0, row.y, row.w - 72.0, row.h);
                r.label(text, &labels[i], &style(weight, 24.0, color), Align::Left);
            }
            if selected {
                let tint = if focused { c::INK } else { c::ACCENT };
                let mark = Rect::new(row.right() - 48.0, row.y, 28.0, row.h);
                r.image_in(&icon!("check", 20, 20), mark, 0.5, 0.5, tint);
            }
        }
    }
}

impl Screen for Osd {
    fn key(&mut self, key: Key, now: Instant) -> Outcome {
        self.last_input = now;
        match key {
            Key::Stop => return Outcome::Command(Command::Stop),
            Key::PlayPause => {
                // Pausing brings the panel up (it stays while paused, like the skin's seek bar),
                // except under the Up-next card, which keeps the remote.
                if !self.st.paused && self.st.up_next.is_none() {
                    self.show(now);
                }
                return self.toggle_pause();
            }
            Key::Home | Key::Menu => return Outcome::Ignored,
            _ => {}
        }
        if self.card_owns_keys()
            && matches!(key, Key::Left | Key::Right | Key::Ok | Key::Back)
        {
            return self.up_next_key(key);
        }
        if !self.visible {
            return match key {
                Key::Back => Outcome::Command(Command::Stop),
                Key::Left | Key::Right | Key::Up if self.seekable() => {
                    self.show_with(Focus::Bar, now);
                    Outcome::Changed
                }
                Key::Ok | Key::Down | Key::Info | Key::Left | Key::Right | Key::Up => {
                    self.show(now);
                    Outcome::Changed
                }
                _ => Outcome::Consumed,
            };
        }
        if self.picker.is_some() {
            return self.picker_key(key, now);
        }
        let n = self.buttons().len();
        match (self.focus, key) {
            (_, Key::Back) => {
                self.hide(now);
                Outcome::Changed
            }
            (Focus::Bar, Key::Left) => self.seek_by(-1.0, now),
            (Focus::Bar, Key::Right) => self.seek_by(1.0, now),
            (Focus::Bar, Key::Up | Key::Down) => {
                self.set_focus(Focus::Button(self.last_button.min(n - 1)), Some(now));
                Outcome::Changed
            }
            (Focus::Bar, Key::Ok) => self.toggle_pause(),
            (Focus::Button(i), Key::Left) if i > 0 => {
                self.set_focus(Focus::Button(i - 1), Some(now));
                Outcome::Changed
            }
            (Focus::Button(i), Key::Right) if i + 1 < n => {
                self.set_focus(Focus::Button(i + 1), Some(now));
                Outcome::Changed
            }
            (Focus::Button(_), Key::Up) if self.seekable() => {
                self.set_focus(Focus::Bar, Some(now));
                Outcome::Changed
            }
            (Focus::Button(i), Key::Ok) => self.activate(i, now),
            _ => Outcome::Consumed,
        }
    }

    fn tick(&mut self, now: Instant) -> bool {
        let mut changed = self.up_next_tick(now);
        if std::mem::take(&mut self.restart_idle) {
            self.last_input = now;
        }
        if self
            .seek
            .as_ref()
            .is_some_and(|s| now >= s.last + SEEK_HOLD)
        {
            self.seek = None;
            self.refresh();
            changed = true;
        }
        if self.hide_deadline().is_some_and(|d| now >= d) {
            self.hide(now);
            changed = true;
        }
        changed
    }

    fn animating(&self, now: Instant) -> bool {
        self.fade.active(now)
            || self.card.fade.active(now)
            || (self.visible && self.focus_anim.active(now))
            || self.picker.as_ref().is_some_and(|p| p.anim.active(now))
    }

    fn next_deadline(&self, now: Instant) -> Option<Instant> {
        if (self.restart_idle && self.visible) || self.card.pending {
            return Some(now);
        }
        let seek = self.seek.as_ref().map(|s| s.last + SEEK_HOLD);
        match (seek, self.hide_deadline()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn draw(&self, r: &mut Renderer, now: Instant) {
        self.draw_notice(r);
        self.draw_osd(r, now);
        self.draw_up_next(r, now);
    }

    fn transparent(&self) -> bool {
        true
    }
}

impl Osd {
    fn draw_osd(&self, r: &mut Renderer, now: Instant) {
        let a = self.fade.get(now);
        if a <= 0.0 {
            return;
        }
        r.set_opacity(a);
        let b = |k: f32| c::BASE.fade(k);
        // Top scrim + clock (Custom_1109) and the display-size bottom scrim.
        r.gradient_v(
            Rect::new(0.0, 0.0, CANVAS_W, 220.0),
            &[(0.0, b(0.70)), (1.0, b(0.0))],
        );
        r.gradient_v(
            Rect::new(0.0, CANVAS_H - 480.0, CANVAS_W, 480.0),
            &[
                (0.0, b(0.0)),
                (0.3, b(0.55)),
                (0.6, b(0.88)),
                (1.0, b(0.95)),
            ],
        );
        let clock = Rect::new(CANVAS_W - MARGIN - 300.0, 52.0, 300.0, 52.0);
        r.label(
            clock,
            &self.d.clock,
            &style(Weight::Medium, 26.0, c::TEXT2),
            Align::Right,
        );

        // The panel rises 40 px as it fades in (VideoOSD's open animation).
        r.set_offset(0.0, (1.0 - a) * 40.0);
        match &self.picker {
            Some(p) => self.draw_picker(r, p, now),
            None => self.draw_info(r),
        }
        self.draw_buttons(r, now);
        r.set_offset(0.0, 0.0);
        r.set_opacity(1.0);
    }
}

// ---- samples ------------------------------------------------------------------------

fn track(
    id: i64,
    lang: &str,
    title: &str,
    codec: &str,
    channels: Option<u32>,
    selected: bool,
) -> Track {
    Track {
        id,
        lang: lang.into(),
        title: title.into(),
        codec: codec.into(),
        channels,
        selected,
        ..Track::default()
    }
}

/// An episode 42 minutes in, at 20:30.
pub fn sample_state() -> PlaybackState {
    PlaybackState {
        title: "Widow's Bay".into(),
        subtitle: "S1 · E7 · The Lighthouse Keeper".into(),
        fileinfo: fileinfo_label(Some(1080), "", "ac3", Some(6)),
        position: 42.0 * 60.0 + 10.0,
        duration: 58.0 * 60.0 + 24.0,
        cached: 95.0,
        paused: false,
        audio: vec![
            track(1, "eng", "", "ac3", Some(6), true),
            track(2, "eng", "Commentary", "aac", Some(2), false),
            track(3, "tur", "", "eac3", Some(6), false),
        ],
        subtitles: vec![
            track(1, "eng", "", "subrip", None, false),
            Track {
                hearing_impaired: true,
                ..track(2, "eng", "", "subrip", None, false)
            },
            track(3, "tur", "", "hdmv_pgs_subtitle", None, false),
            Track {
                forced: true,
                ..track(4, "eng", "", "subrip", None, false)
            },
        ],
        clock: 20 * 3600 + 30 * 60,
        ..PlaybackState::default()
    }
}

/// A live channel at 21:12 with a programme ending at 22:00.
pub fn sample_live_state(art_dir: &str) -> PlaybackState {
    let ch = |i: usize, num: &str, name: &str, now: &str, logo: &str| Channel {
        item: ItemRef {
            source: Source::Live,
            kind: Kind::Channel,
            id: format!("ch{i}"),
        },
        number: num.into(),
        name: name.into(),
        now: now.into(),
        logo: if logo.is_empty() {
            String::new()
        } else {
            format!("{art_dir}/{logo}.png")
        },
    };
    PlaybackState {
        title: "Kurtlar Vadisi".into(),
        subtitle: "1 · TRT 1 · 21:00 – 22:00".into(),
        fileinfo: fileinfo_label(Some(1080), "", "aac", Some(2)),
        position: 12.0 * 60.0,
        live: true,
        live_end: Some(22 * 3600),
        audio: vec![track(1, "tur", "", "aac", Some(2), true)],
        clock: 21 * 3600 + 12 * 60,
        channels: vec![
            ch(0, "1", "TRT 1", "Kurtlar Vadisi", "fav0"),
            ch(1, "2", "ATV", "Ana Haber", "fav1"),
            ch(2, "3", "Show TV", "Kızılcık Şerbeti", "fav2"),
            ch(3, "4", "Kanal D", "Arka Sokaklar", "fav3"),
            ch(4, "5", "Star TV", "Yalı Çapkını", "fav4"),
            ch(5, "6", "TRT 2", "", "g0_0"),
            ch(6, "7", "TGRT Haber", "Gece Bülteni", "g1_0"),
            ch(7, "10425", "FILMBOX ACTION ᴴᴰ", "", ""),
            ch(
                8,
                "10426",
                "TABII SPORT 6 ᴿᴬᵂ",
                "Ωmega · Canlı ✓ – Süper Lig…",
                "",
            ),
        ],
        current_channel: 0,
        ..PlaybackState::default()
    }
}

/// The OSD up over an episode, Play/Pause focused.
pub fn sample(_art_dir: &str) -> Box<dyn Screen> {
    let now = Instant::now();
    let mut osd = Osd::new(sample_state(), now);
    osd.show(now);
    Box::new(osd)
}

/// The OSD up over a live channel.
pub fn sample_live(art_dir: &str) -> Box<dyn Screen> {
    let now = Instant::now();
    let mut osd = Osd::new(sample_live_state(art_dir), now);
    osd.show(now);
    Box::new(osd)
}
