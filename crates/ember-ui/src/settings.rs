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
//!
//! Profile (last root row, value = the active profile's name) opens a sub-level built from
//! [`SettingsModel::profile`]; see [`ProfileRow`]. Its contract:
//! - Switch profile → `Outcome::Open(Route::Profiles { gate: false })`; on `SelectProfile`
//!   the app closes the picker and this modal.
//! - Rename / Add profile → `Outcome::Open(Route::ProfileName { .. })`; on `RenameProfile` /
//!   `CreateProfile` the app pops the keyboard and calls [`Settings::set_profiles`].
//! - Colour (Left / Right, or OK = next) → `Command::SetProfileColor`; Autoplay (OK, Left /
//!   Right) → `Command::SetAutoplay`. Both keep the modal open: the row already shows the
//!   new value.
//! - Set / Change / Remove PIN → `Outcome::Open(Route::PinPad { .. })`; after a successful
//!   `SubmitPin` the app pops the pad and calls `set_profiles` (has_pin changed, so the rows
//!   change).
//! - Delete profile (absent for profile 1) → a confirm sub-level ("Delete Sam" / "Cancel");
//!   confirming returns `Command::DeleteProfile(id)` and the modal returns to the Profile
//!   level. The app deletes, switches to profile 1 if it was active, and calls
//!   `set_profiles` (or closes the modal).

use std::time::Instant;

use ember_core::color::tokens as c;
use ember_core::{Key, Rect, Tween};
use ember_render::{Align, Renderer, Weight, CANVAS_H, CANVAS_W};

use crate::profiles::{avatar_color, ProfileModel, AVATAR_PALETTE};
use crate::widgets::style;
use crate::{AudioOutput, Command, Outcome, PinPurpose, Route, Screen};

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
    /// The active profile (Settings → Profile acts on it).
    pub profile: ProfileModel,
    /// Every profile (the picker and "Add profile"'s next colour come from it).
    pub profiles: Vec<ProfileModel>,
}

/// One row of the Profile sub-level; which rows exist depends on the active profile.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProfileRow {
    Switch,
    Rename,
    Colour,
    Autoplay,
    Subtitles,
    SetPin,
    ChangePin,
    RemovePin,
    Add,
    Delete,
}

impl ProfileRow {
    fn label(self) -> &'static str {
        match self {
            ProfileRow::Switch => "Switch profile",
            ProfileRow::Rename => "Rename",
            ProfileRow::Colour => "Colour",
            ProfileRow::Autoplay => "Autoplay next episode",
            ProfileRow::Subtitles => "Default subtitles",
            ProfileRow::SetPin => "Set PIN",
            ProfileRow::ChangePin => "Change PIN",
            ProfileRow::RemovePin => "Remove PIN",
            ProfileRow::Add => "Add profile",
            ProfileRow::Delete => "Delete profile",
        }
    }
}

/// The Profile sub-level for `p`: PIN rows follow `has_pin`, profile 1 has no Delete.
pub fn profile_rows(p: &ProfileModel) -> Vec<ProfileRow> {
    let mut rows = vec![
        ProfileRow::Switch,
        ProfileRow::Rename,
        ProfileRow::Colour,
        ProfileRow::Autoplay,
        ProfileRow::Subtitles,
    ];
    if p.has_pin {
        rows.extend([ProfileRow::ChangePin, ProfileRow::RemovePin]);
    } else {
        rows.push(ProfileRow::SetPin);
    }
    rows.push(ProfileRow::Add);
    if p.id != 1 {
        rows.push(ProfileRow::Delete);
    }
    rows
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Root,
    Audio,
    Info,
    Power,
    Profile,
    /// "Delete <name>?" confirm under Profile.
    ConfirmDelete,
}

/// Profile is appended last so the existing rows keep their positions.
const ROOT: [&str; 5] = [
    "Refresh Library & Catalogue",
    "Audio Output / Passthrough",
    "System Info",
    "Power",
    "Profile",
];
const ROOT_PROFILE: usize = 4;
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
    /// Profile row to return to when the delete confirm closes.
    profile_parent: usize,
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
            profile_parent: 0,
            open,
        }
    }

    pub fn set_audio(&mut self, audio: AudioOutput) {
        self.model.audio = audio;
    }

    pub fn set_info(&mut self, info: SystemInfo) {
        self.model.info = info;
    }

    /// The app's refresh after a profile change (rename, PIN, add, delete, switch). Focus
    /// stays on the same kind of row when it still exists; a confirm step closes.
    pub fn set_profiles(&mut self, active: ProfileModel, profiles: Vec<ProfileModel>) {
        let row = (self.level == Level::Profile)
            .then(|| self.profile_rows().get(self.focus).copied())
            .flatten();
        self.model.profile = active;
        self.model.profiles = profiles;
        if self.level == Level::ConfirmDelete {
            self.level = Level::Profile;
            self.focus = self.profile_parent;
        }
        if self.level == Level::Profile {
            let rows = self.profile_rows();
            self.focus = row
                .and_then(|r| rows.iter().position(|x| *x == r))
                .unwrap_or(self.focus)
                .min(rows.len() - 1);
        }
    }

    pub fn profile_rows(&self) -> Vec<ProfileRow> {
        profile_rows(&self.model.profile)
    }

    pub fn model(&self) -> &SettingsModel {
        &self.model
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
            Level::Profile => self.profile_rows().len(),
            Level::ConfirmDelete => 2,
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

    fn title(&self) -> String {
        match self.level {
            Level::Root => "Menu".into(),
            Level::Audio => "Audio Output".into(),
            Level::Info => "System Info".into(),
            Level::Power => "Power".into(),
            Level::Profile => format!("Profile · {}", self.model.profile.name),
            Level::ConfirmDelete => format!("Delete {}?", self.model.profile.name),
        }
    }

    fn profile_key(&mut self, key: Key) -> Outcome {
        let rows = self.profile_rows();
        let Some(&row) = rows.get(self.focus) else {
            return Outcome::Consumed;
        };
        let p = &mut self.model.profile;
        let id = p.id;
        let n = AVATAR_PALETTE.len() as u8;
        match (row, key) {
            (ProfileRow::Colour, Key::Left | Key::Right | Key::Ok) => {
                p.color = if key == Key::Left {
                    (p.color % n + n - 1) % n
                } else {
                    (p.color % n + 1) % n
                };
                if let Some(q) = self.model.profiles.iter_mut().find(|q| q.id == id) {
                    q.color = p.color;
                }
                Outcome::Command(Command::SetProfileColor { id, color: p.color })
            }
            (ProfileRow::Autoplay, Key::Left | Key::Right | Key::Ok) => {
                p.autoplay = !p.autoplay;
                if let Some(q) = self.model.profiles.iter_mut().find(|q| q.id == id) {
                    q.autoplay = p.autoplay;
                }
                Outcome::Command(Command::SetAutoplay { id, on: p.autoplay })
            }
            (ProfileRow::Subtitles, Key::Left | Key::Right | Key::Ok) => {
                let next = if p.subtitle_lang.eq_ignore_ascii_case("tr") {
                    "en"
                } else {
                    "tr"
                };
                p.subtitle_lang = next.into();
                if let Some(q) = self.model.profiles.iter_mut().find(|q| q.id == id) {
                    q.subtitle_lang = p.subtitle_lang.clone();
                }
                Outcome::Command(Command::SetSubtitleLang {
                    id,
                    lang: p.subtitle_lang.clone(),
                })
            }
            (_, Key::Ok) => {
                let pin = |purpose| {
                    Outcome::Open(Route::PinPad {
                        purpose,
                        name: p.name.clone(),
                    })
                };
                match row {
                    ProfileRow::Switch => Outcome::Open(Route::Profiles { gate: false }),
                    ProfileRow::Rename => Outcome::Open(Route::ProfileName {
                        profile: Some(id),
                        text: p.name.clone(),
                    }),
                    ProfileRow::SetPin => pin(PinPurpose::Set { profile: id }),
                    ProfileRow::ChangePin => pin(PinPurpose::Change { profile: id }),
                    ProfileRow::RemovePin => pin(PinPurpose::Remove { profile: id }),
                    ProfileRow::Add => Outcome::Open(Route::ProfileName {
                        profile: None,
                        text: String::new(),
                    }),
                    ProfileRow::Delete => {
                        self.profile_parent = self.focus;
                        self.level = Level::ConfirmDelete;
                        // Cancel first: a stray OK must not delete.
                        self.focus = 1;
                        Outcome::Changed
                    }
                    ProfileRow::Colour | ProfileRow::Autoplay | ProfileRow::Subtitles => {
                        Outcome::Consumed
                    }
                }
            }
            _ => Outcome::Consumed,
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
            Key::Back | Key::Menu => match self.level {
                Level::Root => Outcome::Back,
                Level::ConfirmDelete => {
                    self.level = Level::Profile;
                    self.focus = self.profile_parent;
                    Outcome::Changed
                }
                _ => {
                    self.level = Level::Root;
                    self.focus = self.parent;
                    Outcome::Changed
                }
            },
            Key::Up if self.focus > 0 => {
                self.focus -= 1;
                Outcome::Changed
            }
            Key::Down if self.focus + 1 < self.rows() => {
                self.focus += 1;
                Outcome::Changed
            }
            Key::Left | Key::Right | Key::Ok if self.level == Level::Profile => {
                self.profile_key(key)
            }
            Key::Ok => match (self.level, self.focus) {
                (Level::Root, 0) => Outcome::Command(Command::RefreshLibrary),
                (Level::Root, 1) => self.enter(Level::Audio),
                (Level::Root, 2) => self.enter(Level::Info),
                (Level::Root, 3) => self.enter(Level::Power),
                (Level::Root, _) => self.enter(Level::Profile),
                (Level::Profile, _) => Outcome::Consumed,
                (Level::ConfirmDelete, 0) => {
                    self.level = Level::Profile;
                    self.focus = self.profile_parent;
                    Outcome::Command(Command::DeleteProfile(self.model.profile.id))
                }
                (Level::ConfirmDelete, _) => {
                    self.level = Level::Profile;
                    self.focus = self.profile_parent;
                    Outcome::Changed
                }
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
            &self.title(),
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
                    let value = match i {
                        1 => audio_label(self.model.audio),
                        ROOT_PROFILE => self.model.profile.name.as_str(),
                        _ => "",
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
            Level::Profile => {
                let p = &self.model.profile;
                for (i, row) in self.profile_rows().into_iter().enumerate() {
                    let focused = self.focus == i;
                    let rect = at(i);
                    match row {
                        ProfileRow::Colour => {
                            Self::row(r, rect, row.label(), "", false, focused);
                            // ‹ swatch › on the right: Left / Right cycle.
                            let sw = Rect::new(rect.right() - 24.0 - 34.0 - 28.0, rect.y + 16.0, 34.0, 34.0);
                            r.fill(sw, 17.0, avatar_color(p.color));
                            let ink = if focused { c::INK } else { c::MUTED };
                            let arrows = style(Weight::Medium, 24.0, ink);
                            r.label(
                                Rect::new(sw.x - 32.0, rect.y, 24.0, rect.h),
                                "‹",
                                &arrows,
                                Align::Center,
                            );
                            r.label(
                                Rect::new(sw.right() + 4.0, rect.y, 24.0, rect.h),
                                "›",
                                &arrows,
                                Align::Center,
                            );
                        }
                        ProfileRow::Autoplay => {
                            let v = if p.autoplay { "On" } else { "Off" };
                            Self::row(r, rect, row.label(), v, false, focused);
                        }
                        ProfileRow::Subtitles => {
                            Self::row(
                                r,
                                rect,
                                row.label(),
                                p.subtitle_lang_label(),
                                false,
                                focused,
                            );
                        }
                        _ => Self::row(r, rect, row.label(), "", false, focused),
                    }
                }
            }
            Level::ConfirmDelete => {
                let label = format!("Delete {}", self.model.profile.name);
                Self::row(r, at(0), &label, "", false, self.focus == 0);
                Self::row(r, at(1), "Cancel", "", false, self.focus == 1);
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
        profile: crate::profiles::sample_profiles()[1].clone(),
        profiles: crate::profiles::sample_profiles(),
    }
}

pub fn sample(_art_dir: &str) -> Box<dyn Screen> {
    Box::new(Settings::new(sample_model(), Instant::now()))
}

/// Settings opened on the Profile sub-level (Sam, with a PIN).
pub fn sample_profile(_art_dir: &str) -> Box<dyn Screen> {
    let mut s = Settings::new(sample_model(), Instant::now());
    s.focus = ROOT_PROFILE;
    s.enter(Level::Profile);
    s.focus = 2;
    Box::new(s)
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
        assert_eq!(s.focus(), 4);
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

    fn with_profile(p: ProfileModel) -> Settings {
        let mut m = sample_model();
        m.profile = p;
        let mut s = Settings::new(m, Instant::now());
        press(&mut s, &[Key::Down, Key::Down, Key::Down, Key::Down, Key::Ok]);
        assert_eq!(s.level(), Level::Profile);
        s
    }

    fn profile(id: i64, has_pin: bool) -> ProfileModel {
        ProfileModel {
            id,
            name: "Sam".into(),
            color: 2,
            has_pin,
            autoplay: true,
            subtitle_lang: "en".into(),
        }
    }

    #[test]
    fn profile_rows_follow_pin_and_default_profile() {
        use ProfileRow::*;
        let s = with_profile(profile(2, false));
        assert_eq!(
            s.profile_rows(),
            vec![Switch, Rename, Colour, Autoplay, Subtitles, SetPin, Add, Delete]
        );
        let s = with_profile(profile(2, true));
        assert_eq!(
            s.profile_rows(),
            vec![
                Switch, Rename, Colour, Autoplay, Subtitles, ChangePin, RemovePin, Add, Delete
            ]
        );
        let s = with_profile(profile(1, true));
        assert_eq!(
            s.profile_rows(),
            vec![Switch, Rename, Colour, Autoplay, Subtitles, ChangePin, RemovePin, Add],
            "profile 1 can't be deleted"
        );
    }

    #[test]
    fn profile_actions() {
        let mut s = with_profile(profile(2, true));
        assert_eq!(s.focus(), 0);
        assert_eq!(
            press(&mut s, &[Key::Ok]),
            Outcome::Open(Route::Profiles { gate: false })
        );
        assert_eq!(press(&mut s, &[Key::Left]), Outcome::Consumed, "plain rows ignore Left");
        assert_eq!(
            press(&mut s, &[Key::Down, Key::Ok]),
            Outcome::Open(Route::ProfileName {
                profile: Some(2),
                text: "Sam".into()
            })
        );
        assert_eq!(
            press(&mut s, &[Key::Down, Key::Right]),
            Outcome::Command(Command::SetProfileColor { id: 2, color: 3 })
        );
        assert_eq!(
            press(&mut s, &[Key::Left, Key::Left, Key::Left, Key::Left]),
            Outcome::Command(Command::SetProfileColor { id: 2, color: 7 }),
            "wraps below 0"
        );
        assert_eq!(s.model().profile.color, 7);
        assert_eq!(
            press(&mut s, &[Key::Down, Key::Ok]),
            Outcome::Command(Command::SetAutoplay { id: 2, on: false })
        );
        assert_eq!(
            press(&mut s, &[Key::Down, Key::Ok]),
            Outcome::Command(Command::SetSubtitleLang {
                id: 2,
                lang: "tr".into()
            })
        );
        assert_eq!(
            press(&mut s, &[Key::Left]),
            Outcome::Command(Command::SetSubtitleLang {
                id: 2,
                lang: "en".into()
            })
        );
        assert_eq!(
            press(&mut s, &[Key::Down, Key::Ok]),
            Outcome::Open(Route::PinPad {
                purpose: PinPurpose::Change { profile: 2 },
                name: "Sam".into()
            })
        );
        assert_eq!(
            press(&mut s, &[Key::Down, Key::Ok]),
            Outcome::Open(Route::PinPad {
                purpose: PinPurpose::Remove { profile: 2 },
                name: "Sam".into()
            })
        );
        assert_eq!(
            press(&mut s, &[Key::Down, Key::Ok]),
            Outcome::Open(Route::ProfileName {
                profile: None,
                text: String::new()
            })
        );
        // Delete: confirm level, Cancel focused first.
        assert_eq!(press(&mut s, &[Key::Down, Key::Ok]), Outcome::Changed);
        assert_eq!((s.level(), s.focus()), (Level::ConfirmDelete, 1));
        assert_eq!(press(&mut s, &[Key::Ok]), Outcome::Changed);
        assert_eq!((s.level(), s.focus()), (Level::Profile, 8));
        press(&mut s, &[Key::Ok]);
        assert_eq!(press(&mut s, &[Key::Back]), Outcome::Changed);
        assert_eq!((s.level(), s.focus()), (Level::Profile, 8), "Back returns to Profile");
        press(&mut s, &[Key::Ok]);
        assert_eq!(
            press(&mut s, &[Key::Up, Key::Ok]),
            Outcome::Command(Command::DeleteProfile(2))
        );
        assert_eq!(s.level(), Level::Profile);
        assert_eq!(press(&mut s, &[Key::Back]), Outcome::Changed);
        assert_eq!((s.level(), s.focus()), (Level::Root, ROOT_PROFILE));
    }

    #[test]
    fn set_pin_row_and_refresh() {
        let mut s = with_profile(profile(2, false));
        assert_eq!(
            press(
                &mut s,
                &[Key::Down, Key::Down, Key::Down, Key::Down, Key::Down, Key::Ok]
            ),
            Outcome::Open(Route::PinPad {
                purpose: PinPurpose::Set { profile: 2 },
                name: "Sam".into()
            })
        );
        // The app stored a PIN: Set PIN is gone, focus keeps its position (Change PIN).
        s.set_profiles(profile(2, true), vec![profile(2, true)]);
        assert_eq!(s.profile_rows()[s.focus()], ProfileRow::ChangePin);
        // Deleted while confirming: the confirm closes.
        press(&mut s, &[Key::Down, Key::Down, Key::Down, Key::Ok]);
        assert_eq!(s.level(), Level::ConfirmDelete);
        s.set_profiles(profile(1, false), vec![profile(1, false)]);
        assert_eq!(s.level(), Level::Profile);
        assert!(s.focus() < s.profile_rows().len());
    }

    #[test]
    fn fade_in_settles() {
        let now = Instant::now();
        let s = Settings::new(sample_model(), now);
        assert!(s.animating(now));
        assert!(!s.animating(now + std::time::Duration::from_millis(200)));
    }
}
