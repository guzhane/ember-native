//! Settings / quick menu modal from the top-menu gear (SPEC §5.7). Styled like skin.ember's
//! `Custom_1154_EmberMenu.xml`: the screen below dimmed with `e_dimbg`, a centred 560 px
//! slate card, a "Menu" title and 496x66 rows (white fill + dark ink when focused). Sub-levels
//! (audio output, system info, power) replace the rows inside the same card; Back closes a
//! sub-level first, then the modal.
//!
//! App contract: `Command::RefreshLibrary`, `DisplayStandby`, `Reboot`, `PowerOff` and
//! `RestartEmber` are final: the app pops the modal after acting on them. `Command::SetAudioOutput` keeps the
//! modal open (the check mark has already moved); the app applies it and may call
//! [`Settings::set_audio`] if the output it ended up with differs.

use std::time::Instant;

use ember_core::color::tokens as c;
use ember_core::{Key, Rect, Tween};
use ember_render::{Align, Renderer, Weight, CANVAS_H, CANVAS_W};

use crate::widgets::style;
use crate::{AudioOutput, Command, Outcome, Screen};

/// The System Info panel. Strings arrive pre-formatted from the app ("192.168.1.40",
/// "52 °C", "18.2 GB free of 29.1 GB", "Today 04:12"); empty shows a dash.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SystemInfo {
    pub ip: String,
    pub cpu_temp: String,
    pub disk: String,
    pub last_sync: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SettingsModel {
    pub audio: AudioOutput,
    pub info: SystemInfo,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Root,
    Audio,
    Info,
    Power,
}

const ROOT: [&str; 4] = [
    "Refresh Library & Catalogue",
    "Audio Output / Passthrough",
    "System Info",
    "Power",
];
const AUDIO: [(AudioOutput, &str); 3] = [
    (AudioOutput::HdmiAuto, "HDMI Auto"),
    (AudioOutput::Passthrough, "Passthrough"),
    (AudioOutput::StereoPcm, "Stereo PCM"),
];
/// One line under each Audio Output choice: what reaches the soundbar (the Pi's HDMI path,
/// see ember-player's `AudioOutput` and docs/audio-passthrough.md).
const AUDIO_HINTS: [&str; 3] = [
    "Decoded · multichannel sent as Dolby Digital 5.1",
    "AC-3 / E-AC-3 bitstreamed · rest as Dolby Digital 5.1",
    "Everything downmixed to 2.0 PCM",
];
/// "Turn off projector" first: the everyday choice (standby over HDMI-CEC, Pi keeps running).
const POWER: [&str; 4] = ["Turn off projector", "Reboot", "Power Off", "Restart Ember"];

const CARD_W: f32 = 560.0;
const ROW_W: f32 = 496.0;
const ROW_H: f32 = 66.0;
/// Audio Output rows carry a hint line.
const AUDIO_ROW_H: f32 = 86.0;
const ROW_GAP: f32 = 12.0;
const PAD: f32 = 32.0;
const LIST_TOP: f32 = 90.0;
const INFO_ROW_H: f32 = 56.0;
const FADE_MS: u64 = 160;

fn audio_label(a: AudioOutput) -> &'static str {
    AUDIO
        .iter()
        .find(|(o, _)| *o == a)
        .map(|(_, l)| *l)
        .unwrap_or("")
}

pub struct Settings {
    model: SettingsModel,
    level: Level,
    focus: usize,
    /// Root row to return to when a sub-level closes.
    parent: usize,
    open: Tween,
}

impl Settings {
    pub fn new(model: SettingsModel, now: Instant) -> Self {
        let mut open = Tween::fixed(0.0, now);
        open.go(1.0, now, FADE_MS);
        Settings {
            model,
            level: Level::Root,
            focus: 0,
            parent: 0,
            open,
        }
    }

    pub fn set_audio(&mut self, audio: AudioOutput) {
        self.model.audio = audio;
    }

    pub fn set_info(&mut self, info: SystemInfo) {
        self.model.info = info;
    }

    pub fn level(&self) -> Level {
        self.level
    }

    pub fn focus(&self) -> usize {
        self.focus
    }

    /// Focusable rows at the current level (System Info has none).
    fn rows(&self) -> usize {
        match self.level {
            Level::Root => ROOT.len(),
            Level::Audio => AUDIO.len(),
            Level::Info => 0,
            Level::Power => POWER.len(),
        }
    }

    fn enter(&mut self, level: Level) -> Outcome {
        self.parent = self.focus;
        self.level = level;
        self.focus = match level {
            Level::Audio => AUDIO
                .iter()
                .position(|(o, _)| *o == self.model.audio)
                .unwrap_or(0),
            _ => 0,
        };
        Outcome::Changed
    }

    fn row_h(&self) -> f32 {
        if self.level == Level::Audio {
            AUDIO_ROW_H
        } else {
            ROW_H
        }
    }

    fn title(&self) -> &'static str {
        match self.level {
            Level::Root => "Menu",
            Level::Audio => "Audio Output",
            Level::Info => "System Info",
            Level::Power => "Power",
        }
    }

    fn card(&self) -> Rect {
        let body = match self.level {
            Level::Info => 4.0 * INFO_ROW_H,
            _ => {
                let n = self.rows() as f32;
                n * self.row_h() + (n - 1.0) * ROW_GAP
            }
        };
        let h = LIST_TOP + body + PAD;
        Rect::new(
            ((CANVAS_W - CARD_W) / 2.0).round(),
            ((CANVAS_H - h) / 2.0).round(),
            CARD_W,
            h,
        )
    }

    fn row(r: &mut Renderer, rect: Rect, label: &str, value: &str, check: bool, focused: bool) {
        r.fill(rect, 12.0, if focused { c::PILL_ON } else { c::BTN });
        let ink = if focused { c::INK } else { c::TEXT };
        let st = style(Weight::Medium, 24.0, ink);
        r.label(
            Rect::new(rect.x + 24.0, rect.y, rect.w - 48.0, rect.h),
            label,
            &st,
            Align::Left,
        );
        let right = Rect::new(rect.x + 24.0, rect.y, rect.w - 48.0, rect.h);
        if !value.is_empty() {
            let st = style(
                Weight::Regular,
                22.0,
                if focused { c::INK } else { c::MUTED },
            );
            r.label(right, value, &st, Align::Right);
        }
        if check {
            let tint = if focused { c::INK } else { c::ACCENT };
            r.image_in(&crate::icon!("check", 20, 20), right, 1.0, 0.5, tint);
        }
    }
}

impl Screen for Settings {
    fn key(&mut self, key: Key, _now: Instant) -> Outcome {
        match key {
            Key::Back | Key::Menu => {
                if self.level == Level::Root {
                    Outcome::Back
                } else {
                    self.level = Level::Root;
                    self.focus = self.parent;
                    Outcome::Changed
                }
            }
            Key::Up if self.focus > 0 => {
                self.focus -= 1;
                Outcome::Changed
            }
            Key::Down if self.focus + 1 < self.rows() => {
                self.focus += 1;
                Outcome::Changed
            }
            Key::Ok => match (self.level, self.focus) {
                (Level::Root, 0) => Outcome::Command(Command::RefreshLibrary),
                (Level::Root, 1) => self.enter(Level::Audio),
                (Level::Root, 2) => self.enter(Level::Info),
                (Level::Root, _) => self.enter(Level::Power),
                (Level::Audio, i) => {
                    let out = AUDIO[i.min(AUDIO.len() - 1)].0;
                    self.model.audio = out;
                    Outcome::Command(Command::SetAudioOutput(out))
                }
                (Level::Info, _) => Outcome::Consumed,
                (Level::Power, 0) => Outcome::Command(Command::DisplayStandby),
                (Level::Power, 1) => Outcome::Command(Command::Reboot),
                (Level::Power, 2) => Outcome::Command(Command::PowerOff),
                (Level::Power, _) => Outcome::Command(Command::RestartEmber),
            },
            // A modal swallows everything else so nothing reaches the page below.
            _ => Outcome::Consumed,
        }
    }

    fn animating(&self, now: Instant) -> bool {
        self.open.active(now)
    }

    fn draw(&self, r: &mut Renderer, now: Instant) {
        r.set_opacity(self.open.get(now));
        r.fill(Rect::new(0.0, 0.0, CANVAS_W, CANVAS_H), 0.0, c::DIM_BG);
        let card = self.card();
        // Skin `dialog_tint` (#1C2027) is not a token yet; CARD is the nearest.
        r.fill(card, 12.0, c::CARD);
        let st = style(Weight::SemiBold, 26.0, c::TEXT2);
        r.label(
            Rect::new(card.x + PAD, card.y + 30.0, ROW_W, 36.0),
            self.title(),
            &st,
            Align::Left,
        );
        let x = card.x + PAD;
        let top = card.y + LIST_TOP;
        let rh = self.row_h();
        let at = |i: usize| Rect::new(x, top + i as f32 * (rh + ROW_GAP), ROW_W, rh);
        match self.level {
            Level::Root => {
                for (i, label) in ROOT.iter().enumerate() {
                    let value = if i == 1 {
                        audio_label(self.model.audio)
                    } else {
                        ""
                    };
                    Self::row(r, at(i), label, value, false, self.focus == i);
                }
            }
            Level::Audio => {
                for (i, (out, label)) in AUDIO.iter().enumerate() {
                    let row = at(i);
                    let focused = self.focus == i;
                    r.fill(row, 12.0, if focused { c::PILL_ON } else { c::BTN });
                    let ink = if focused { c::INK } else { c::TEXT };
                    let top = Rect::new(row.x + 24.0, row.y + 10.0, row.w - 48.0, 40.0);
                    r.label(top, label, &style(Weight::Medium, 24.0, ink), Align::Left);
                    if *out == self.model.audio {
                        let tint = if focused { c::INK } else { c::ACCENT };
                        r.image_in(&crate::icon!("check", 20, 20), top, 1.0, 0.5, tint);
                    }
                    let hint = style(
                        Weight::Regular,
                        18.0,
                        if focused { c::INK } else { c::MUTED },
                    );
                    r.label(
                        Rect::new(row.x + 24.0, row.y + 48.0, row.w - 48.0, 26.0),
                        AUDIO_HINTS[i],
                        &hint,
                        Align::Left,
                    );
                }
            }
            Level::Power => {
                for (i, label) in POWER.iter().enumerate() {
                    Self::row(r, at(i), label, "", false, self.focus == i);
                }
            }
            Level::Info => {
                let info = &self.model.info;
                let rows = [
                    ("IP Address", &info.ip),
                    ("CPU Temperature", &info.cpu_temp),
                    ("Disk Space", &info.disk),
                    ("Last Sync", &info.last_sync),
                ];
                let key_st = style(Weight::Regular, 22.0, c::MUTED);
                let val_st = style(Weight::Medium, 22.0, c::TEXT);
                for (i, (k, v)) in rows.iter().enumerate() {
                    let rr = Rect::new(x, top - 6.0 + i as f32 * INFO_ROW_H, ROW_W, INFO_ROW_H);
                    r.label(rr, k, &key_st, Align::Left);
                    let v = if v.is_empty() { "—" } else { v.as_str() };
                    r.label(
                        Rect::new(rr.x + 200.0, rr.y, rr.w - 200.0, rr.h),
                        v,
                        &val_st,
                        Align::Right,
                    );
                    if i + 1 < rows.len() {
                        r.fill(Rect::new(rr.x, rr.bottom() - 1.0, rr.w, 1.0), 0.0, c::PILL);
                    }
                }
            }
        }
        r.set_opacity(1.0);
    }

    fn transparent(&self) -> bool {
        true
    }
}

pub fn sample_model() -> SettingsModel {
    SettingsModel {
        audio: AudioOutput::HdmiAuto,
        info: SystemInfo {
            ip: "192.168.1.40".into(),
            cpu_temp: "52 °C".into(),
            disk: "18.2 GB free of 29.1 GB".into(),
            last_sync: "Today 04:12".into(),
        },
    }
}

pub fn sample(_art_dir: &str) -> Box<dyn Screen> {
    Box::new(Settings::new(sample_model(), Instant::now()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(s: &mut Settings, keys: &[Key]) -> Outcome {
        let now = Instant::now();
        let mut last = Outcome::Ignored;
        for k in keys {
            last = s.key(*k, now);
        }
        last
    }

    fn new() -> Settings {
        Settings::new(sample_model(), Instant::now())
    }

    #[test]
    fn refresh_and_edges() {
        let mut s = new();
        assert_eq!(
            press(&mut s, &[Key::Up]),
            Outcome::Consumed,
            "edge never leaks to the page"
        );
        assert_eq!(press(&mut s, &[Key::Left]), Outcome::Consumed);
        assert_eq!(
            press(&mut s, &[Key::Ok]),
            Outcome::Command(Command::RefreshLibrary)
        );
        assert_eq!(press(&mut s, &[Key::Down; 9]), Outcome::Consumed);
        assert_eq!(s.focus(), 3);
        assert_eq!(press(&mut s, &[Key::Back]), Outcome::Back);
    }

    #[test]
    fn audio_sub_list() {
        let mut s = new();
        press(&mut s, &[Key::Down, Key::Ok]);
        assert_eq!(s.level(), Level::Audio);
        assert_eq!(s.focus(), 0, "focus starts on the current output");
        let o = press(&mut s, &[Key::Down, Key::Ok]);
        assert_eq!(
            o,
            Outcome::Command(Command::SetAudioOutput(AudioOutput::Passthrough))
        );
        assert_eq!(s.model.audio, AudioOutput::Passthrough);
        assert_eq!(press(&mut s, &[Key::Back]), Outcome::Changed);
        assert_eq!(
            (s.level(), s.focus()),
            (Level::Root, 1),
            "Back restores the parent row"
        );
        press(&mut s, &[Key::Ok]);
        assert_eq!(s.focus(), 1, "reopens on Passthrough");
    }

    #[test]
    fn info_and_power() {
        let mut s = new();
        press(&mut s, &[Key::Down, Key::Down, Key::Ok]);
        assert_eq!(s.level(), Level::Info);
        assert_eq!(press(&mut s, &[Key::Down]), Outcome::Consumed);
        assert_eq!(press(&mut s, &[Key::Ok]), Outcome::Consumed);
        press(&mut s, &[Key::Back, Key::Down, Key::Ok]);
        assert_eq!(s.level(), Level::Power);
        assert_eq!(
            press(&mut s, &[Key::Ok]),
            Outcome::Command(Command::DisplayStandby),
            "Turn off projector is first"
        );
        assert_eq!(
            press(&mut s, &[Key::Down, Key::Ok]),
            Outcome::Command(Command::Reboot)
        );
        assert_eq!(
            press(&mut s, &[Key::Down, Key::Ok]),
            Outcome::Command(Command::PowerOff)
        );
        assert_eq!(
            press(&mut s, &[Key::Down, Key::Ok]),
            Outcome::Command(Command::RestartEmber)
        );
        assert_eq!(press(&mut s, &[Key::Back, Key::Back]), Outcome::Back);
    }

    #[test]
    fn fade_in_settles() {
        let now = Instant::now();
        let s = Settings::new(sample_model(), now);
        assert!(s.animating(now));
        assert!(!s.animating(now + std::time::Duration::from_millis(200)));
    }
}
