//! "Who's watching?" profile picker (docs/specs/profiles-autoplay/spec.md §4): a full-screen
//! page with a title and one row of avatar tiles (a 160 px circle in the profile's palette
//! colour, its uppercase initial, the name under it). The focused tile scales like cards and
//! wears the amber focus ring.
//!
//! Keys: Left / Right move, OK picks. A profile without a PIN returns
//! `Command::SelectProfile(id)`; one with a PIN opens `Route::PinPad { Unlock }` (the app
//! selects the profile once the pad's `Command::SubmitPin` checks out). Two modes:
//! - `gate = true` (startup): nothing leaves the picker except a choice. Back, Home and Menu
//!   are `Consumed` so the shell cannot go Home or open Settings around the gate.
//! - `gate = false` (Settings → Profile → Switch profile): Back returns `Outcome::Back`.

use std::time::Instant;

use ember_core::color::tokens as c;
use ember_core::{Color, Key, Rect, Tween};
use ember_render::{Align, Renderer, Weight, CANVAS_H, CANVAS_W};

use crate::widgets::{focus_amount, focus_ring, style, FOCUS_MS, MARGIN};
use crate::{Command, Outcome, PinPurpose, Route, Screen};

/// The 8-colour avatar palette (spec §4); `ProfileModel::color` indexes it (mod 8). Same
/// order as the web client and `ember-data` (`profiles.color`).
pub const AVATAR_PALETTE: [Color; 8] = [
    Color::argb(0xFFF5B83D),
    Color::argb(0xFFE5484D),
    Color::argb(0xFF3E9BF5),
    Color::argb(0xFF46A758),
    Color::argb(0xFF8E4EC6),
    Color::argb(0xFFF76B15),
    Color::argb(0xFF12A594),
    Color::argb(0xFFD6409F),
];

/// Palette colour for an index (wraps).
pub fn avatar_color(index: u8) -> Color {
    AVATAR_PALETTE[index as usize % AVATAR_PALETTE.len()]
}

/// One profile as the UI sees it (the app fills it from `ember_data::Profile`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ProfileModel {
    pub id: i64,
    pub name: String,
    /// Index into [`AVATAR_PALETTE`].
    pub color: u8,
    pub has_pin: bool,
    /// Autoplay next episode (Up-next card).
    pub autoplay: bool,
    /// Default subtitle language (`"en"` or `"tr"`).
    pub subtitle_lang: String,
}

impl Default for ProfileModel {
    /// Profile 1 as the migration creates it.
    fn default() -> Self {
        ProfileModel {
            id: 1,
            name: "Han".into(),
            color: 0,
            has_pin: false,
            autoplay: true,
            subtitle_lang: "en".into(),
        }
    }
}

impl ProfileModel {
    /// Human-readable label for `subtitle_lang`.
    pub fn subtitle_lang_label(&self) -> &'static str {
        if self.subtitle_lang.eq_ignore_ascii_case("tr") {
            "Turkish"
        } else {
            "English"
        }
    }

    /// Uppercase first letter of the name ("?" for an empty name).
    pub fn initial(&self) -> String {
        self.name
            .trim()
            .chars()
            .next()
            .map(|ch| ch.to_uppercase().collect())
            .unwrap_or_else(|| "?".into())
    }
}

/// Avatar diameter.
pub const AVATAR: f32 = 160.0;
const PITCH: f32 = AVATAR + 88.0;
const TITLE_Y: f32 = 300.0;
const ROW_Y: f32 = 430.0;
/// Focused avatars grow more than cards (a lone circle reads smaller than a poster).
const AVATAR_SCALE: f32 = 0.10;

/// Draw one avatar circle with its initial; `amount` is the focus progress (0..1).
pub fn draw_avatar(r: &mut Renderer, base: Rect, p: &ProfileModel, amount: f32, focused: bool) {
    let rect = base.scaled(1.0 + AVATAR_SCALE * amount);
    let radius = rect.w / 2.0;
    r.fill(rect, radius, avatar_color(p.color));
    let st = style(Weight::SemiBold, rect.h * 0.45, c::INK);
    r.label(rect, &p.initial(), &st, Align::Center);
    if focused {
        focus_ring(r, rect.inflate(4.0), radius + 4.0);
    }
}

pub struct ProfilePicker {
    profiles: Vec<ProfileModel>,
    gate: bool,
    focus: usize,
    prev: usize,
    anim: Tween,
}

impl ProfilePicker {
    /// `active` is the profile to start on (falls back to the first).
    pub fn new(profiles: Vec<ProfileModel>, active: i64, gate: bool, now: Instant) -> Self {
        let focus = profiles.iter().position(|p| p.id == active).unwrap_or(0);
        ProfilePicker {
            profiles,
            gate,
            focus,
            prev: focus,
            anim: Tween::fixed(1.0, now),
        }
    }

    pub fn focus(&self) -> usize {
        self.focus
    }

    pub fn gate(&self) -> bool {
        self.gate
    }

    /// Replace the list (a profile was added or renamed elsewhere), keeping focus on the
    /// same profile id when it still exists.
    pub fn set_profiles(&mut self, profiles: Vec<ProfileModel>) {
        let id = self.profiles.get(self.focus).map(|p| p.id);
        self.focus = id
            .and_then(|id| profiles.iter().position(|p| p.id == id))
            .unwrap_or(0)
            .min(profiles.len().saturating_sub(1));
        self.prev = self.focus;
        self.profiles = profiles;
    }

    fn move_to(&mut self, to: usize, now: Instant) -> Outcome {
        if to == self.focus || to >= self.profiles.len() {
            return Outcome::Consumed;
        }
        self.prev = self.focus;
        self.focus = to;
        self.anim.restart(0.0, 1.0, now, FOCUS_MS);
        Outcome::Changed
    }

    fn choose(&self) -> Outcome {
        let Some(p) = self.profiles.get(self.focus) else {
            return Outcome::Consumed;
        };
        if p.has_pin {
            Outcome::Open(Route::PinPad {
                purpose: PinPurpose::Unlock { profile: p.id },
                name: p.name.clone(),
            })
        } else {
            Outcome::Command(Command::SelectProfile(p.id))
        }
    }

    /// X of tile `i`: the row is centred when it fits, else scrolled so the focused tile
    /// stays on screen.
    fn tile_x(&self, i: usize) -> f32 {
        let n = self.profiles.len() as f32;
        let total = n * PITCH - (PITCH - AVATAR);
        let avail = CANVAS_W - 2.0 * MARGIN;
        let start = if total <= avail {
            (CANVAS_W - total) / 2.0
        } else {
            let want = CANVAS_W / 2.0 - AVATAR / 2.0 - self.focus as f32 * PITCH;
            want.clamp(CANVAS_W - MARGIN - total, MARGIN)
        };
        (start + i as f32 * PITCH).round()
    }
}

impl Screen for ProfilePicker {
    fn key(&mut self, key: Key, now: Instant) -> Outcome {
        match key {
            Key::Left if self.focus > 0 => self.move_to(self.focus - 1, now),
            Key::Right => self.move_to(self.focus + 1, now),
            Key::Ok => self.choose(),
            Key::Back if !self.gate => Outcome::Back,
            Key::Home | Key::Menu if !self.gate => Outcome::Ignored,
            _ => Outcome::Consumed,
        }
    }

    fn animating(&self, now: Instant) -> bool {
        self.anim.active(now)
    }

    fn draw(&self, r: &mut Renderer, now: Instant) {
        r.fill(Rect::new(0.0, 0.0, CANVAS_W, CANVAS_H), 0.0, c::BASE);
        r.label(
            Rect::new(0.0, TITLE_Y, CANVAS_W, 60.0),
            "Who's watching?",
            &style(Weight::SemiBold, 48.0, c::TEXT),
            Align::Center,
        );
        for (i, p) in self.profiles.iter().enumerate() {
            let x = self.tile_x(i);
            if x + AVATAR < 0.0 || x > CANVAS_W {
                continue;
            }
            let base = Rect::new(x, ROW_Y, AVATAR, AVATAR);
            let amount = focus_amount(&self.focus, &self.prev, &i, &self.anim, now);
            let focused = i == self.focus;
            draw_avatar(r, base, p, amount, focused);
            let st = if focused {
                style(Weight::SemiBold, 26.0, c::TEXT)
            } else {
                style(Weight::Medium, 26.0, c::MUTED)
            };
            // Names may be wider than the tile (24 chars): the whole pitch less a gutter,
            // ellipsised beyond that.
            let name = Rect::new(
                x - (PITCH - AVATAR) / 2.0 + 8.0,
                ROW_Y + AVATAR + 32.0,
                PITCH - 16.0,
                36.0,
            );
            r.label(name, &p.name, &st, Align::Center);
            if p.has_pin {
                let lock = Rect::new(name.x, name.bottom() + 4.0, name.w, 28.0);
                r.label(
                    lock,
                    "PIN",
                    &style(Weight::Medium, 18.0, c::DIM),
                    Align::Center,
                );
            }
        }
        if !self.gate {
            r.label(
                Rect::new(0.0, CANVAS_H - 140.0, CANVAS_W, 40.0),
                "Back to close",
                &style(Weight::Regular, 22.0, c::DIM),
                Align::Center,
            );
        }
    }
}

pub fn sample_profiles() -> Vec<ProfileModel> {
    let p = |id, name: &str, color, has_pin, subtitle_lang: &str| ProfileModel {
        id,
        name: name.into(),
        color,
        has_pin,
        autoplay: true,
        subtitle_lang: subtitle_lang.into(),
    };
    vec![
        p(1, "Home", 0, false, "en"),
        p(2, "Sam", 2, true, "tr"),
        p(3, "Alexandria-Konstantinos", 4, false, "en"),
        p(4, "kids", 3, false, "en"),
    ]
}

pub fn sample(_art_dir: &str) -> Box<dyn Screen> {
    Box::new(ProfilePicker::new(
        sample_profiles(),
        2,
        true,
        Instant::now(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(p: &mut ProfilePicker, keys: &[Key]) -> Outcome {
        let now = Instant::now();
        let mut last = Outcome::Ignored;
        for k in keys {
            last = p.key(*k, now);
        }
        last
    }

    #[test]
    fn starts_on_active_and_moves() {
        let mut p = ProfilePicker::new(sample_profiles(), 3, false, Instant::now());
        assert_eq!(p.focus(), 2);
        assert_eq!(press(&mut p, &[Key::Left]), Outcome::Changed);
        assert_eq!(p.focus(), 1);
        assert_eq!(
            press(&mut p, &[Key::Left, Key::Left]),
            Outcome::Consumed,
            "left edge"
        );
        assert_eq!(p.focus(), 0);
        assert_eq!(
            press(&mut p, &[Key::Right; 9]),
            Outcome::Consumed,
            "right edge"
        );
        assert_eq!(p.focus(), 3);
        assert_eq!(press(&mut p, &[Key::Up]), Outcome::Consumed);
        let unknown = ProfilePicker::new(sample_profiles(), 99, false, Instant::now());
        assert_eq!(unknown.focus(), 0);
    }

    #[test]
    fn selection_with_and_without_pin() {
        let mut p = ProfilePicker::new(sample_profiles(), 1, true, Instant::now());
        assert_eq!(
            press(&mut p, &[Key::Ok]),
            Outcome::Command(Command::SelectProfile(1))
        );
        assert_eq!(
            press(&mut p, &[Key::Right, Key::Ok]),
            Outcome::Open(Route::PinPad {
                purpose: PinPurpose::Unlock { profile: 2 },
                name: "Sam".into()
            })
        );
    }

    #[test]
    fn gate_ignores_back_home_menu() {
        let mut p = ProfilePicker::new(sample_profiles(), 1, true, Instant::now());
        for k in [Key::Back, Key::Home, Key::Menu, Key::Info] {
            assert_eq!(p.key(k, Instant::now()), Outcome::Consumed, "{k:?}");
        }
        let mut s = ProfilePicker::new(sample_profiles(), 1, false, Instant::now());
        assert_eq!(press(&mut s, &[Key::Back]), Outcome::Back);
        assert_eq!(press(&mut s, &[Key::Home]), Outcome::Ignored);
    }

    #[test]
    fn set_profiles_keeps_focus_by_id() {
        let mut p = ProfilePicker::new(sample_profiles(), 3, false, Instant::now());
        let mut list = sample_profiles();
        list.remove(0);
        p.set_profiles(list);
        assert_eq!(p.focus(), 1, "still on profile 3");
        p.set_profiles(vec![ProfileModel::default()]);
        assert_eq!(p.focus(), 0);
    }

    #[test]
    fn initials_and_palette() {
        let mut m = ProfileModel::default();
        assert_eq!(m.initial(), "H");
        m.name = " ömer".into();
        assert_eq!(m.initial(), "Ö");
        m.name.clear();
        assert_eq!(m.initial(), "?");
        assert_eq!(avatar_color(9), AVATAR_PALETTE[1]);
        assert_eq!(avatar_color(0), Color::argb(0xFFF5B83D));
    }
}
