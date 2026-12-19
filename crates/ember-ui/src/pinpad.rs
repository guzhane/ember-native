//! PIN pad (docs/specs/profiles-autoplay/spec.md §4): a full-screen modal with a title, four
//! masked dots and a 3×4 grid (1-9, Delete, 0, OK). D-pad moves, OK on a digit appends it
//! (max 4; the fourth digit moves focus to OK), Delete removes the last digit, OK submits once
//! four digits are in. Back cancels (`Outcome::Back`); Home and Menu are swallowed so the
//! shell can't route around a lock.
//!
//! # Request / reply with the app
//!
//! The pad never sees stored PINs. It walks through the stages of its [`PinPurpose`]
//! locally and emits one `Command::SubmitPin { purpose, current, new }` at the end:
//!
//! | purpose  | stages                         | emitted                                  |
//! |----------|--------------------------------|------------------------------------------|
//! | `Unlock` | Current                        | `current: Some(pin)`, `new: None`        |
//! | `Set`    | New → Confirm                  | `current: None`, `new: Some(pin)`        |
//! | `Change` | Current → New → Confirm        | `current: Some(old)`, `new: Some(pin)`   |
//! | `Remove` | Current                        | `current: Some(pin)`, `new: None`        |
//!
//! A Confirm that doesn't match the New entry is handled here: "PINs don't match", shake,
//! back to New (no command). After a `SubmitPin` the app replies synchronously with one of:
//! - success → pop the pad (and do the follow-up: select the profile, refresh Settings);
//! - wrong current PIN → [`PinPad::reject`]`("Wrong PIN", now)`: the pad clears everything,
//!   shakes, shows the message and restarts at its first stage;
//! - a storage error → `reject` with a short message, or pop the pad and log.
//!
//! Until the app replies the pad keeps showing four filled dots; further digits are ignored
//! (`awaiting()` is true) so a double OK can't submit twice.

use std::f32::consts::PI;
use std::time::Instant;

use ember_core::color::tokens as c;
use ember_core::{Key, Rect, Tween};
use ember_render::{Align, Renderer, Weight, CANVAS_H, CANVAS_W};

use crate::widgets::style;
use crate::{Command, Outcome, PinPurpose, Screen};

pub const PIN_LEN: usize = 4;

/// Which entry the pad is collecting.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Current,
    New,
    Confirm,
}

/// A pad key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PadKey {
    Digit(u8),
    Delete,
    Submit,
}

const GRID: [[PadKey; 3]; 4] = [
    [PadKey::Digit(1), PadKey::Digit(2), PadKey::Digit(3)],
    [PadKey::Digit(4), PadKey::Digit(5), PadKey::Digit(6)],
    [PadKey::Digit(7), PadKey::Digit(8), PadKey::Digit(9)],
    [PadKey::Delete, PadKey::Digit(0), PadKey::Submit],
];

const KEY_W: f32 = 168.0;
const KEY_H: f32 = 96.0;
const GAP: f32 = 16.0;
const GRID_W: f32 = 3.0 * KEY_W + 2.0 * GAP;
const GRID_X: f32 = (CANVAS_W - GRID_W) / 2.0;
const TITLE_Y: f32 = 150.0;
const DOTS_Y: f32 = 250.0;
const DOT: f32 = 28.0;
const DOT_GAP: f32 = 36.0;
const MSG_Y: f32 = 304.0;
const GRID_Y: f32 = 380.0;
const SHAKE_MS: u64 = 420;

pub struct PinPad {
    purpose: PinPurpose,
    name: String,
    stage: Stage,
    digits: String,
    /// The current PIN once entered (Change).
    current: Option<String>,
    /// The new PIN awaiting confirmation (Set, Change).
    first: Option<String>,
    /// Shown under the dots until the next digit.
    message: String,
    row: usize,
    col: usize,
    /// 1 → 0 after a reject / mismatch; drives the dots' shake.
    shake: Tween,
    awaiting: bool,
}

impl PinPad {
    /// `name` is the profile's display name (title "Enter PIN for Sam").
    pub fn new(purpose: PinPurpose, name: &str, now: Instant) -> Self {
        PinPad {
            purpose,
            name: name.to_string(),
            stage: Self::first_stage(purpose),
            digits: String::new(),
            current: None,
            first: None,
            message: String::new(),
            row: 0,
            col: 0,
            shake: Tween::fixed(0.0, now),
            awaiting: false,
        }
    }

    fn first_stage(purpose: PinPurpose) -> Stage {
        match purpose {
            PinPurpose::Set { .. } => Stage::New,
            _ => Stage::Current,
        }
    }

    pub fn purpose(&self) -> PinPurpose {
        self.purpose
    }

    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// Digits entered at the current stage (for tests; never drawn).
    pub fn entered(&self) -> usize {
        self.digits.len()
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn focused(&self) -> PadKey {
        GRID[self.row][self.col]
    }

    /// True after `SubmitPin` until the app pops the pad or calls [`PinPad::reject`].
    pub fn awaiting(&self) -> bool {
        self.awaiting
    }

    /// The app's "no": clear every entry, show `msg` ("Wrong PIN"), shake, and start over at
    /// the first stage (Change asks for the current PIN again).
    pub fn reject(&mut self, msg: &str, now: Instant) {
        self.stage = Self::first_stage(self.purpose);
        self.current = None;
        self.first = None;
        self.awaiting = false;
        self.fail(msg, now);
        self.row = 0;
        self.col = 0;
    }

    fn fail(&mut self, msg: &str, now: Instant) {
        self.digits.clear();
        self.message = msg.to_string();
        self.shake.restart(1.0, 0.0, now, SHAKE_MS);
    }

    pub fn title(&self) -> String {
        match (self.purpose, self.stage) {
            (PinPurpose::Unlock { .. }, _) => format!("Enter PIN for {}", self.name),
            (_, Stage::Current) => "Enter current PIN".into(),
            (_, Stage::New) => "Set a new PIN".into(),
            (_, Stage::Confirm) => "Confirm PIN".into(),
        }
    }

    fn submit(&mut self, now: Instant) -> Outcome {
        if self.digits.len() < PIN_LEN || self.awaiting {
            return Outcome::Consumed;
        }
        let pin = std::mem::take(&mut self.digits);
        let send = |pad: &mut PinPad, current: Option<String>, new: Option<String>| {
            pad.awaiting = true;
            // Keep four filled dots while the app checks.
            pad.digits = "0".repeat(PIN_LEN);
            Outcome::Command(Command::SubmitPin {
                purpose: pad.purpose,
                current,
                new,
            })
        };
        match (self.purpose, self.stage) {
            (PinPurpose::Unlock { .. } | PinPurpose::Remove { .. }, _) => {
                send(self, Some(pin), None)
            }
            (PinPurpose::Change { .. }, Stage::Current) => {
                self.current = Some(pin);
                self.next_stage(Stage::New)
            }
            (_, Stage::Current) | (_, Stage::New) => {
                self.first = Some(pin);
                self.next_stage(Stage::Confirm)
            }
            (_, Stage::Confirm) => {
                if self.first.as_deref() == Some(pin.as_str()) {
                    let current = self.current.clone();
                    send(self, current, Some(pin))
                } else {
                    self.first = None;
                    self.stage = Stage::New;
                    self.fail("PINs don't match", now);
                    self.row = 0;
                    self.col = 0;
                    Outcome::Changed
                }
            }
        }
    }

    fn next_stage(&mut self, stage: Stage) -> Outcome {
        self.stage = stage;
        self.message.clear();
        self.row = 0;
        self.col = 0;
        Outcome::Changed
    }

    fn press(&mut self, now: Instant) -> Outcome {
        if self.awaiting {
            return Outcome::Consumed;
        }
        match self.focused() {
            PadKey::Digit(d) => {
                if self.digits.len() >= PIN_LEN {
                    return Outcome::Consumed;
                }
                self.digits.push(char::from(b'0' + d));
                self.message.clear();
                if self.digits.len() == PIN_LEN {
                    (self.row, self.col) = (3, 2);
                }
                Outcome::Changed
            }
            PadKey::Delete => {
                if self.digits.pop().is_none() {
                    return Outcome::Consumed;
                }
                Outcome::Changed
            }
            PadKey::Submit => self.submit(now),
        }
    }

    fn arrow(&mut self, key: Key) -> Outcome {
        let before = (self.row, self.col);
        match key {
            Key::Up if self.row > 0 => self.row -= 1,
            Key::Down if self.row < 3 => self.row += 1,
            Key::Left if self.col > 0 => self.col -= 1,
            Key::Right if self.col < 2 => self.col += 1,
            _ => {}
        }
        if (self.row, self.col) == before {
            Outcome::Consumed
        } else {
            Outcome::Changed
        }
    }

    fn key_rect(row: usize, col: usize) -> Rect {
        Rect::new(
            GRID_X + col as f32 * (KEY_W + GAP),
            GRID_Y + row as f32 * (KEY_H + GAP),
            KEY_W,
            KEY_H,
        )
    }
}

impl Screen for PinPad {
    fn key(&mut self, key: Key, now: Instant) -> Outcome {
        match key {
            Key::Back => Outcome::Back,
            Key::Ok => self.press(now),
            Key::Up | Key::Down | Key::Left | Key::Right => self.arrow(key),
            _ => Outcome::Consumed,
        }
    }

    fn animating(&self, now: Instant) -> bool {
        self.shake.active(now)
    }

    fn draw(&self, r: &mut Renderer, now: Instant) {
        r.fill(
            Rect::new(0.0, 0.0, CANVAS_W, CANVAS_H),
            0.0,
            c::DIM_BG_STRONG,
        );
        r.label(
            Rect::new(0.0, TITLE_Y, CANVAS_W, 56.0),
            &self.title(),
            &style(Weight::SemiBold, 40.0, c::TEXT),
            Align::Center,
        );

        // Dots: damped sine sideways while the shake tween runs.
        let k = self.shake.get(now);
        let dx = (k * PI * 6.0).sin() * 24.0 * k;
        let dots_w = PIN_LEN as f32 * DOT + (PIN_LEN as f32 - 1.0) * DOT_GAP;
        let x0 = (CANVAS_W - dots_w) / 2.0 + dx;
        for i in 0..PIN_LEN {
            let d = Rect::new(x0 + i as f32 * (DOT + DOT_GAP), DOTS_Y, DOT, DOT);
            if i < self.digits.len() {
                r.fill(d, DOT / 2.0, c::TEXT);
            } else {
                r.ring(d, DOT / 2.0, 2.0, c::MUTED);
            }
        }
        if !self.message.is_empty() {
            r.label(
                Rect::new(0.0, MSG_Y, CANVAS_W, 40.0),
                &self.message,
                &style(Weight::Medium, 26.0, c::LIVE),
                Align::Center,
            );
        }

        for (row, keys) in GRID.iter().enumerate() {
            for (col, k) in keys.iter().enumerate() {
                let rect = Self::key_rect(row, col);
                let on = (row, col) == (self.row, self.col);
                let ready = *k == PadKey::Submit && self.digits.len() == PIN_LEN;
                let fill = if on {
                    c::PILL_ON
                } else if matches!(k, PadKey::Digit(_)) {
                    c::PILL
                } else {
                    c::BTN
                };
                r.fill(rect, 16.0, fill);
                let (label, size) = match k {
                    PadKey::Digit(d) => (d.to_string(), 40.0),
                    PadKey::Delete => ("Delete".to_string(), 26.0),
                    PadKey::Submit => ("OK".to_string(), 28.0),
                };
                let color = if on {
                    c::INK
                } else if ready {
                    c::ACCENT
                } else if matches!(k, PadKey::Digit(_)) {
                    c::TEXT
                } else {
                    c::TEXT2
                };
                let weight = if on || ready {
                    Weight::SemiBold
                } else {
                    Weight::Medium
                };
                r.label(rect, &label, &style(weight, size, color), Align::Center);
            }
        }
        let bottom = GRID_Y + 4.0 * (KEY_H + GAP) + 24.0;
        r.label(
            Rect::new(0.0, bottom, CANVAS_W, 36.0),
            "Back to cancel",
            &style(Weight::Regular, 22.0, c::DIM),
            Align::Center,
        );
    }

    fn transparent(&self) -> bool {
        true
    }
}

pub fn sample(_art_dir: &str) -> Box<dyn Screen> {
    let now = Instant::now();
    let mut pad = PinPad::new(PinPurpose::Unlock { profile: 2 }, "Sam", now);
    pad.digits = "12".into();
    pad.message = "Wrong PIN".into();
    pad.row = 1;
    pad.col = 1;
    Box::new(pad)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(p: &mut PinPad, keys: &[Key]) -> Outcome {
        let now = Instant::now();
        let mut last = Outcome::Ignored;
        for k in keys {
            last = p.key(*k, now);
        }
        last
    }

    /// Type `pin` by walking to each digit from wherever focus is, then press OK on it.
    fn type_pin(p: &mut PinPad, pin: &str) {
        for ch in pin.chars() {
            let d = ch.to_digit(10).unwrap() as u8;
            let (row, col) = if d == 0 {
                (3, 1)
            } else {
                ((d as usize - 1) / 3, (d as usize - 1) % 3)
            };
            p.row = row;
            p.col = col;
            press(p, &[Key::Ok]);
        }
    }

    fn submit(p: &mut PinPad) -> Outcome {
        p.row = 3;
        p.col = 2;
        press(p, &[Key::Ok])
    }

    fn unlock() -> PinPad {
        PinPad::new(PinPurpose::Unlock { profile: 2 }, "Sam", Instant::now())
    }

    #[test]
    fn digits_delete_and_cap() {
        let mut p = unlock();
        assert_eq!(p.title(), "Enter PIN for Sam");
        assert_eq!(p.focused(), PadKey::Digit(1));
        assert_eq!(press(&mut p, &[Key::Ok]), Outcome::Changed);
        assert_eq!(p.entered(), 1);
        assert_eq!(press(&mut p, &[Key::Down; 3]), Outcome::Changed);
        assert_eq!(p.focused(), PadKey::Delete);
        assert_eq!(press(&mut p, &[Key::Ok]), Outcome::Changed);
        assert_eq!(p.entered(), 0);
        assert_eq!(
            press(&mut p, &[Key::Ok]),
            Outcome::Consumed,
            "nothing to delete"
        );
        assert_eq!(submit(&mut p), Outcome::Consumed, "OK needs 4 digits");
        type_pin(&mut p, "12345");
        assert_eq!(p.entered(), 4, "max 4");
        assert_eq!(p.digits, "1234");
        type_pin(&mut p, "123");
        p.digits = "123".into();
        type_pin(&mut p, "4");
        assert_eq!(p.focused(), PadKey::Submit, "the 4th digit focuses OK");
        assert_eq!(
            press(&mut p, &[Key::Right, Key::Down]),
            Outcome::Consumed,
            "edges"
        );
    }

    #[test]
    fn unlock_submits_and_reject_clears() {
        let mut p = unlock();
        type_pin(&mut p, "1234");
        assert_eq!(
            submit(&mut p),
            Outcome::Command(Command::SubmitPin {
                purpose: PinPurpose::Unlock { profile: 2 },
                current: Some("1234".into()),
                new: None,
            })
        );
        assert!(p.awaiting());
        assert_eq!(submit(&mut p), Outcome::Consumed, "no double submit");
        type_pin(&mut p, "5");
        assert_eq!(p.entered(), 4, "digits ignored while awaiting");
        let now = Instant::now();
        p.reject("Wrong PIN", now);
        assert!(!p.awaiting());
        assert_eq!(p.entered(), 0);
        assert_eq!(p.message(), "Wrong PIN");
        assert!(p.animating(now), "shakes");
        assert!(!p.animating(now + std::time::Duration::from_millis(SHAKE_MS)));
        type_pin(&mut p, "9");
        assert_eq!(p.message(), "", "typing clears the message");
    }

    #[test]
    fn set_new_confirm_and_mismatch() {
        let mut p = PinPad::new(PinPurpose::Set { profile: 3 }, "Kids", Instant::now());
        assert_eq!(
            (p.stage(), p.title().as_str()),
            (Stage::New, "Set a new PIN")
        );
        type_pin(&mut p, "1111");
        assert_eq!(submit(&mut p), Outcome::Changed);
        assert_eq!(
            (p.stage(), p.title().as_str()),
            (Stage::Confirm, "Confirm PIN")
        );
        assert_eq!(p.entered(), 0);
        type_pin(&mut p, "2222");
        assert_eq!(submit(&mut p), Outcome::Changed, "mismatch is local");
        assert_eq!(p.stage(), Stage::New);
        assert_eq!(p.message(), "PINs don't match");
        type_pin(&mut p, "4321");
        submit(&mut p);
        type_pin(&mut p, "4321");
        assert_eq!(
            submit(&mut p),
            Outcome::Command(Command::SubmitPin {
                purpose: PinPurpose::Set { profile: 3 },
                current: None,
                new: Some("4321".into()),
            })
        );
    }

    #[test]
    fn change_needs_current_and_reject_restarts() {
        let mut p = PinPad::new(PinPurpose::Change { profile: 2 }, "Sam", Instant::now());
        assert_eq!(p.title(), "Enter current PIN");
        type_pin(&mut p, "1234");
        submit(&mut p);
        assert_eq!(p.stage(), Stage::New);
        type_pin(&mut p, "5678");
        submit(&mut p);
        type_pin(&mut p, "5678");
        assert_eq!(
            submit(&mut p),
            Outcome::Command(Command::SubmitPin {
                purpose: PinPurpose::Change { profile: 2 },
                current: Some("1234".into()),
                new: Some("5678".into()),
            })
        );
        p.reject("Wrong PIN", Instant::now());
        assert_eq!(p.stage(), Stage::Current, "asks for the current PIN again");
        assert_eq!(p.entered(), 0);
    }

    #[test]
    fn remove_sends_current_only() {
        let mut p = PinPad::new(PinPurpose::Remove { profile: 2 }, "Sam", Instant::now());
        type_pin(&mut p, "0000");
        assert_eq!(
            submit(&mut p),
            Outcome::Command(Command::SubmitPin {
                purpose: PinPurpose::Remove { profile: 2 },
                current: Some("0000".into()),
                new: None,
            })
        );
    }

    #[test]
    fn back_cancels_and_shell_keys_are_swallowed() {
        let mut p = unlock();
        assert_eq!(press(&mut p, &[Key::Home]), Outcome::Consumed);
        assert_eq!(press(&mut p, &[Key::Menu]), Outcome::Consumed);
        assert_eq!(press(&mut p, &[Key::Back]), Outcome::Back);
    }
}
