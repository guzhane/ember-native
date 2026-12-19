//! On-screen keyboard for Trex search (SPEC §5.3): a remote-friendly modal over the dimmed
//! page. A title, the text field, an alphabetical 10-column grid (digits on top), and an
//! action row: Space, Delete, Clear, Search. Arrows move the one focus, OK types. Keys are
//! plain glyphs like skin.ember's keyboard (`KeyboardButton`: no key background, the focused
//! key a solid white tile with dark ink); the action keys sit on `e_btn` capsules.
//!
//! Two modes, chosen by the `live` constructor flag:
//! - `live = false` (default search): typing only edits the field (`Changed`). The Search
//!   key returns `Command::Search(text)`; the app runs the search and pops the keyboard.
//!   Back returns `Outcome::Back` and the query is left as it was.
//! - `live = true` (results as you type): every edit (letter, space, delete, clear) returns
//!   `Command::Search(text)` and the app refreshes results WITHOUT popping. The Search key
//!   (labelled "Done") then returns `Outcome::Back`: the last query is already applied.
//!   Back also returns `Outcome::Back`.
//!
//! The app tells the two `Command::Search` meanings apart by the flag it constructed the
//! keyboard with (a distinct `Command` variant is proposed in the report).
//!
//! A third mode, [`Keyboard::profile_name`] (`Route::ProfileName`), names a profile: the
//! field holds at most 24 characters, typing only edits, and the "Save" key returns
//! `Command::RenameProfile { id, name }` (or `CreateProfile { name }` for a new profile)
//! with the trimmed text; an empty name is `Consumed`. The app capitalises, saves and pops.

use std::time::Instant;

use ember_core::color::tokens as c;
use ember_core::{Key, Rect};
use ember_render::{Align, Renderer, Weight, CANVAS_H, CANVAS_W};

use crate::widgets::style;
use crate::{Command, Outcome, Screen};

const GRID: [&str; 4] = ["1234567890", "abcdefghij", "klmnopqrst", "uvwxyz-'.&"];
const COLS: usize = 10;
/// Row index of the action row.
const ACTION_ROW: usize = GRID.len();
const MAX_LEN: usize = 64;
/// Profile names (ember-data accepts 1..=24 characters).
pub const NAME_MAX_LEN: usize = 24;

/// What the Done key does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Search { live: bool },
    /// `Some(id)` renames, `None` creates.
    ProfileName(Option<i64>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Action {
    Space,
    Delete,
    Clear,
    Done,
}

/// Action keys as (action, first column, column span).
const ACTIONS: [(Action, usize, usize); 4] = [
    (Action::Space, 0, 4),
    (Action::Delete, 4, 2),
    (Action::Clear, 6, 2),
    (Action::Done, 8, 2),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum KeyCap {
    Char(char),
    Action(Action),
}

const KEY: f32 = 84.0;
const PITCH: f32 = 96.0;
const GRID_W: f32 = COLS as f32 * PITCH - (PITCH - KEY);
const GRID_X: f32 = (CANVAS_W - GRID_W) / 2.0;
const TITLE_Y: f32 = 190.0;
const FIELD_Y: f32 = 256.0;
const FIELD_H: f32 = 76.0;
const GRID_Y: f32 = 388.0;

pub struct Keyboard {
    title: String,
    text: String,
    mode: Mode,
    row: usize,
    /// Column in grid units; on the action row, any column inside the focused key's span.
    col: usize,
}

impl Keyboard {
    /// `title` shows above the field ("Search Trex"); `text` seeds it with the current
    /// query; `live` selects results-as-you-type (see the module docs).
    pub fn new(title: &str, text: &str, live: bool) -> Self {
        Keyboard {
            title: title.to_string(),
            text: text.chars().take(MAX_LEN).collect(),
            mode: Mode::Search { live },
            row: 1,
            col: 0,
        }
    }

    /// Name entry for a profile (title "Profile name"): `profile: Some(id)` renames it,
    /// `None` creates a new one. See the module docs.
    pub fn profile_name(profile: Option<i64>, text: &str) -> Self {
        Keyboard {
            title: "Profile name".to_string(),
            text: text.chars().take(NAME_MAX_LEN).collect(),
            mode: Mode::ProfileName(profile),
            row: 1,
            col: 0,
        }
    }

    fn live(&self) -> bool {
        self.mode == Mode::Search { live: true }
    }

    fn max_len(&self) -> usize {
        match self.mode {
            Mode::Search { .. } => MAX_LEN,
            Mode::ProfileName(_) => NAME_MAX_LEN,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn focused(&self) -> KeyCap {
        if self.row == ACTION_ROW {
            KeyCap::Action(Self::action_at(self.col).0)
        } else {
            KeyCap::Char(GRID[self.row].chars().nth(self.col).unwrap_or(' '))
        }
    }

    fn action_at(col: usize) -> (Action, usize, usize) {
        *ACTIONS
            .iter()
            .find(|(_, c0, span)| col >= *c0 && col < c0 + span)
            .unwrap_or(&ACTIONS[0])
    }

    fn edited(&self) -> Outcome {
        if self.live() {
            Outcome::Command(Command::Search(self.text.clone()))
        } else {
            Outcome::Changed
        }
    }

    fn press(&mut self) -> Outcome {
        match self.focused() {
            KeyCap::Char(ch) => {
                if self.text.chars().count() >= self.max_len() {
                    return Outcome::Consumed;
                }
                self.text.push(ch);
                self.edited()
            }
            KeyCap::Action(Action::Space) => {
                if self.text.is_empty()
                    || self.text.ends_with(' ')
                    || self.text.chars().count() >= self.max_len()
                {
                    return Outcome::Consumed;
                }
                self.text.push(' ');
                self.edited()
            }
            KeyCap::Action(Action::Delete) => {
                if self.text.pop().is_none() {
                    return Outcome::Consumed;
                }
                self.edited()
            }
            KeyCap::Action(Action::Clear) => {
                if self.text.is_empty() {
                    return Outcome::Consumed;
                }
                self.text.clear();
                self.edited()
            }
            KeyCap::Action(Action::Done) => match self.mode {
                Mode::Search { live: true } => Outcome::Back,
                Mode::Search { live: false } => {
                    Outcome::Command(Command::Search(self.text.trim().to_string()))
                }
                Mode::ProfileName(profile) => {
                    let name = self.text.trim().to_string();
                    match profile {
                        _ if name.is_empty() => Outcome::Consumed,
                        Some(id) => Outcome::Command(Command::RenameProfile { id, name }),
                        None => Outcome::Command(Command::CreateProfile { name }),
                    }
                }
            },
        }
    }

    fn arrow(&mut self, key: Key) -> Outcome {
        let before = (self.row, self.col);
        match key {
            Key::Up if self.row > 0 => self.row -= 1,
            Key::Down if self.row < ACTION_ROW => self.row += 1,
            Key::Left if self.row == ACTION_ROW => {
                let (_, c0, _) = Self::action_at(self.col);
                if c0 > 0 {
                    // Land on the previous key's first column; Up then goes straight above it.
                    self.col = Self::action_at(c0 - 1).1;
                }
            }
            Key::Right if self.row == ACTION_ROW => {
                let (_, c0, span) = Self::action_at(self.col);
                if c0 + span < COLS {
                    self.col = c0 + span;
                }
            }
            Key::Left if self.col > 0 => self.col -= 1,
            Key::Right if self.col + 1 < COLS => self.col += 1,
            _ => {}
        }
        if (self.row, self.col) == before {
            Outcome::Consumed
        } else {
            Outcome::Changed
        }
    }

    fn key_rect(row: usize, c0: usize, span: usize) -> Rect {
        Rect::new(
            GRID_X + c0 as f32 * PITCH,
            GRID_Y + row as f32 * PITCH,
            span as f32 * PITCH - (PITCH - KEY),
            KEY,
        )
    }

    /// The tail of `text` that fits in `w` (the caret end must stay visible).
    fn tail(r: &Renderer, text: &str, st: &ember_render::TextStyle, w: f32) -> String {
        if r.measure(text, st) <= w {
            return text.to_string();
        }
        let chars: Vec<char> = text.chars().collect();
        for start in 1..chars.len() {
            let s: String = std::iter::once('…')
                .chain(chars[start..].iter().copied())
                .collect();
            if r.measure(&s, st) <= w {
                return s;
            }
        }
        String::new()
    }
}

impl Screen for Keyboard {
    fn key(&mut self, key: Key, _now: Instant) -> Outcome {
        match key {
            Key::Back => Outcome::Back,
            Key::Ok => self.press(),
            Key::Up | Key::Down | Key::Left | Key::Right => self.arrow(key),
            Key::Home => Outcome::Ignored,
            _ => Outcome::Consumed,
        }
    }

    fn animating(&self, _now: Instant) -> bool {
        false
    }

    fn draw(&self, r: &mut Renderer, _now: Instant) {
        r.fill(Rect::new(0.0, 0.0, CANVAS_W, CANVAS_H), 0.0, c::DIM_BG_STRONG);
        let full_w = Rect::new(0.0, TITLE_Y, CANVAS_W, 40.0);
        r.label(
            full_w,
            &self.title,
            &style(Weight::SemiBold, 30.0, c::TEXT),
            Align::Center,
        );

        // Text field: a capsule like the mockup's `.search`, search glyph, text and caret.
        let field = Rect::new(GRID_X, FIELD_Y, GRID_W, FIELD_H);
        r.fill(field, FIELD_H / 2.0, c::PILL);
        let naming = matches!(self.mode, Mode::ProfileName(_));
        if !naming {
            let icon_box = Rect::new(field.x + 28.0, field.y, 28.0, field.h);
            r.image_in(
                &crate::icon!("search", 28, 28),
                icon_box,
                0.0,
                0.5,
                c::MUTED,
            );
        }
        let tx = field.x + 76.0;
        let avail = field.right() - 36.0 - tx;
        let st = style(Weight::Medium, 32.0, c::TEXT);
        if self.text.is_empty() {
            let ph = style(Weight::Regular, 32.0, c::WATCHED);
            r.label(
                Rect::new(tx + 8.0, field.y, avail, field.h),
                if naming { "Name" } else { "Movies and shows" },
                &ph,
                Align::Left,
            );
            r.fill(
                Rect::new(tx, field.y + 20.0, 3.0, field.h - 40.0),
                1.5,
                c::ACCENT,
            );
        } else {
            let shown = Self::tail(r, &self.text, &st, avail - 8.0);
            let w = r.label(
                Rect::new(tx, field.y, avail, field.h),
                &shown,
                &st,
                Align::Left,
            );
            r.fill(
                Rect::new(tx + w + 3.0, field.y + 20.0, 3.0, field.h - 40.0),
                1.5,
                c::ACCENT,
            );
        }

        let focused = (
            self.row,
            if self.row == ACTION_ROW {
                Self::action_at(self.col).1
            } else {
                self.col
            },
        );
        for (row, keys) in GRID.iter().enumerate() {
            for (col, ch) in keys.chars().enumerate() {
                let rect = Self::key_rect(row, col, 1);
                let on = focused == (row, col);
                if on {
                    r.fill(rect, 14.0, c::PILL_ON);
                }
                let st = if on {
                    style(Weight::SemiBold, 36.0, c::INK)
                } else {
                    style(Weight::Medium, 36.0, c::TEXT)
                };
                r.label(rect, &ch.to_string(), &st, Align::Center);
            }
        }
        for (action, c0, span) in ACTIONS {
            let rect = Self::key_rect(ACTION_ROW, c0, span);
            let on = focused == (ACTION_ROW, c0);
            r.fill(rect, 14.0, if on { c::PILL_ON } else { c::BTN });
            let label = match action {
                Action::Space => "Space",
                Action::Delete => "Delete",
                Action::Clear => "Clear",
                Action::Done if self.live() => "Done",
                Action::Done if naming => "Save",
                Action::Done => "Search",
            };
            let st = if on {
                style(Weight::SemiBold, 26.0, c::INK)
            } else {
                style(Weight::Medium, 26.0, c::TEXT2)
            };
            r.label(rect, label, &st, Align::Center);
        }
    }

    fn transparent(&self) -> bool {
        true
    }
}

pub fn sample(_art_dir: &str) -> Box<dyn Screen> {
    Box::new(Keyboard::new("Search Trex", "the od", false))
}

/// Profile-name mode, renaming profile 2.
pub fn sample_profile_name(_art_dir: &str) -> Box<dyn Screen> {
    Box::new(Keyboard::profile_name(Some(2), "sam"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(k: &mut Keyboard, keys: &[Key]) -> Outcome {
        let now = Instant::now();
        let mut last = Outcome::Ignored;
        for key in keys {
            last = k.key(*key, now);
        }
        last
    }

    #[test]
    fn types_and_searches() {
        let mut k = Keyboard::new("Search", "", false);
        assert_eq!(k.focused(), KeyCap::Char('a'));
        assert_eq!(press(&mut k, &[Key::Ok]), Outcome::Changed);
        press(&mut k, &[Key::Right, Key::Right, Key::Ok]); // c
        assert_eq!(k.text(), "ac");
        press(&mut k, &[Key::Down, Key::Down, Key::Down]); // action row under column 2: Space
        assert_eq!(k.focused(), KeyCap::Action(Action::Space));
        press(&mut k, &[Key::Ok, Key::Ok]);
        assert_eq!(k.text(), "ac ", "no double spaces");
        press(&mut k, &[Key::Right, Key::Ok]); // Delete
        assert_eq!(k.text(), "ac");
        assert_eq!(press(&mut k, &[Key::Right, Key::Right]), Outcome::Changed);
        assert_eq!(k.focused(), KeyCap::Action(Action::Done));
        assert_eq!(press(&mut k, &[Key::Right]), Outcome::Consumed);
        assert_eq!(
            press(&mut k, &[Key::Ok]),
            Outcome::Command(Command::Search("ac".into()))
        );
        assert_eq!(press(&mut k, &[Key::Back]), Outcome::Back);
    }

    #[test]
    fn live_mode_emits_every_edit() {
        let mut k = Keyboard::new("Search", "x", true);
        assert_eq!(
            press(&mut k, &[Key::Ok]),
            Outcome::Command(Command::Search("xa".into()))
        );
        press(&mut k, &[Key::Down, Key::Down, Key::Down, Key::Right]);
        assert_eq!(k.focused(), KeyCap::Action(Action::Delete));
        assert_eq!(
            press(&mut k, &[Key::Ok]),
            Outcome::Command(Command::Search("x".into()))
        );
        press(&mut k, &[Key::Right]);
        assert_eq!(
            press(&mut k, &[Key::Ok]),
            Outcome::Command(Command::Search(String::new()))
        );
        assert_eq!(
            press(&mut k, &[Key::Ok]),
            Outcome::Consumed,
            "nothing left to clear"
        );
        press(&mut k, &[Key::Right]);
        assert_eq!(
            press(&mut k, &[Key::Ok]),
            Outcome::Back,
            "Done: the query is already applied"
        );
    }

    #[test]
    fn edges_never_leak() {
        let mut k = Keyboard::new("Search", "", false);
        assert_eq!(press(&mut k, &[Key::Left]), Outcome::Consumed);
        assert_eq!(press(&mut k, &[Key::Up, Key::Up]), Outcome::Consumed);
        assert_eq!(press(&mut k, &[Key::Down; 9]), Outcome::Consumed);
        assert_eq!(press(&mut k, &[Key::Left]), Outcome::Consumed);
    }

    #[test]
    fn every_key_reachable_and_wide_keys_round_trip() {
        let mut k = Keyboard::new("Search", "", false);
        let mut seen = std::collections::HashSet::new();
        for row in 0..=ACTION_ROW {
            k.row = row;
            k.col = 0;
            seen.insert(k.focused());
            for _ in 0..COLS {
                k.key(Key::Right, Instant::now());
                seen.insert(k.focused());
            }
        }
        assert_eq!(seen.len(), 40 + ACTIONS.len());
        for (action, c0, _) in ACTIONS {
            k.row = ACTION_ROW;
            k.col = c0;
            press(&mut k, &[Key::Up, Key::Down]);
            assert_eq!(k.focused(), KeyCap::Action(action));
        }
        // Left/Right across the action row then Up lands above the key's first column.
        k.row = ACTION_ROW;
        k.col = 9;
        press(&mut k, &[Key::Left, Key::Up]);
        assert_eq!(k.focused(), KeyCap::Char('-'));
    }

    #[test]
    fn profile_name_mode() {
        let mut k = Keyboard::profile_name(Some(3), "sam");
        assert_eq!(k.title, "Profile name");
        assert_eq!(press(&mut k, &[Key::Ok]), Outcome::Changed, "typing only edits");
        assert_eq!(k.text(), "sama");
        press(&mut k, &[Key::Down, Key::Down, Key::Down, Key::Right, Key::Right, Key::Right]);
        assert_eq!(k.focused(), KeyCap::Action(Action::Done));
        assert_eq!(
            press(&mut k, &[Key::Ok]),
            Outcome::Command(Command::RenameProfile { id: 3, name: "sama".into() })
        );
        let mut k = Keyboard::profile_name(None, "  ");
        k.row = ACTION_ROW;
        k.col = 8;
        assert_eq!(press(&mut k, &[Key::Ok]), Outcome::Consumed, "empty name");
        k.row = 1;
        k.col = 0;
        press(&mut k, &[Key::Ok]);
        k.row = ACTION_ROW;
        k.col = 8;
        assert_eq!(
            press(&mut k, &[Key::Ok]),
            Outcome::Command(Command::CreateProfile { name: "a".into() })
        );
        let mut k = Keyboard::profile_name(None, &"x".repeat(30));
        assert_eq!(k.text().len(), NAME_MAX_LEN);
        assert_eq!(press(&mut k, &[Key::Ok]), Outcome::Consumed, "capped at 24");
        assert_eq!(press(&mut k, &[Key::Back]), Outcome::Back);
    }

    #[test]
    fn length_cap() {
        let mut k = Keyboard::new("Search", &"a".repeat(80), false);
        assert_eq!(k.text().len(), MAX_LEN);
        assert_eq!(press(&mut k, &[Key::Ok]), Outcome::Consumed);
    }
}
