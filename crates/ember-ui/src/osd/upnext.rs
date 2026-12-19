//! Up-next card (docs/specs/profiles-autoplay/spec.md §3), drawn by [`Osd::draw`] over the
//! video, bottom-right: the next episode's 320×180 thumb, "Up next", "<label> · <title>",
//! "Playing in N" and two buttons, **Play now** (default focus) and **Cancel**.
//!
//! The app owns all timing. It sets [`PlaybackState::up_next`] when the card should show
//! (episode, autoplay on, remaining ≤ 30 s), counts `countdown` down once a second, and sets
//! it back to `None` when it acts (countdown 0, `Command::PlayNext`, `Command::CancelUpNext`,
//! a seek out of the lead window, a new item). The UI only renders and routes keys:
//! - Each time `up_next` goes from `None` to `Some` the card re-focuses Play now, the OSD
//!   hides (and closes any picker), and the card fades in. The fades start at the next
//!   `tick` (`next_deadline` asks for one at once), so the card is invisible until then.
//! - While the card shows and the OSD is hidden, the card owns Left / Right (focus), OK
//!   (Play now → `PlayNext`, Cancel → `CancelUpNext`) and Back (`CancelUpNext`).
//! - PlayPause and Stop keep their usual meaning (pausing does not raise the OSD while the
//!   card shows, so the card keeps the remote). Up / Down / Info bring the OSD up as
//!   usual (Up on the bar), so the viewer can still seek; while the OSD is up it owns the
//!   keys and the card sits above it unfocused. Back or the OSD's auto-hide hands the keys
//!   back to the card.

use std::time::Instant;

use ember_core::color::tokens as c;
use ember_core::{Color, Key, Rect, Tween};
use ember_render::{Align, Fit, ImageReq, Renderer, Weight, CANVAS_W};

use super::{Osd, PlaybackState, BTN_TOP, FADE_IN_MS};
use crate::widgets::{pill, style, MARGIN};
use crate::{Command, Outcome};

/// What the card shows; part of [`PlaybackState`].
#[derive(Clone, PartialEq, Debug, Default)]
pub struct UpNextModel {
    /// Episode title.
    pub title: String,
    /// "S2 · E5".
    pub label: String,
    /// Thumb image path or URL (16:9); empty for none.
    pub thumb: String,
    /// Seconds left before the app plays the next episode; `None` hides the line.
    pub countdown: Option<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UpNextButton {
    PlayNow,
    Cancel,
}

#[derive(Clone, Debug)]
pub(super) struct Card {
    pub(super) focus: UpNextButton,
    pub(super) fade: Tween,
    /// The card just appeared: the next `tick` starts its fade-in and the OSD's fade-out.
    pub(super) pending: bool,
}

impl Card {
    pub(super) fn new(now: Instant) -> Self {
        Card {
            focus: UpNextButton::PlayNow,
            fade: Tween::fixed(0.0, now),
            pending: false,
        }
    }
}

const PAD: f32 = 20.0;
const THUMB_W: f32 = 320.0;
const THUMB_H: f32 = 180.0;
const TEXT_W: f32 = 400.0;
const CARD_W: f32 = PAD + THUMB_W + 28.0 + TEXT_W + PAD;
const CARD_H: f32 = THUMB_H + 2.0 * PAD;
const BTN_H: f32 = 52.0;
/// Card bottom with the OSD hidden, and with it up (above the title block at y 700).
const BOTTOM_ALONE: f32 = BTN_TOP + super::BTN_H;
const BOTTOM_OVER_OSD: f32 = 680.0;

impl Osd {
    /// The card's focused button, or `None` when no card shows.
    pub fn up_next_focus(&self) -> Option<UpNextButton> {
        self.st.up_next.as_ref().map(|_| self.card.focus)
    }

    /// True when the card owns the remote (it shows and the OSD is hidden).
    pub(super) fn card_owns_keys(&self) -> bool {
        self.st.up_next.is_some() && !self.visible
    }

    /// Called from `update` with the previous `up_next`.
    pub(super) fn up_next_changed(&mut self, before: &Option<UpNextModel>) {
        if before.is_none() && self.st.up_next.is_some() {
            self.card.focus = UpNextButton::PlayNow;
            self.card.fade = Tween::fixed(0.0, self.last_input);
            self.card.pending = true;
            // `update` has no clock: hide now, fade in `tick`.
            self.visible = false;
            self.picker = None;
        }
    }

    /// `tick` part: start the fades queued by `up_next_changed`.
    pub(super) fn up_next_tick(&mut self, now: Instant) -> bool {
        if !std::mem::take(&mut self.card.pending) {
            return false;
        }
        self.card.fade.go(1.0, now, FADE_IN_MS);
        // Unless the viewer raised the OSD again since `update`.
        if !self.visible {
            self.fade.go(0.0, now, super::FADE_OUT_MS);
        }
        true
    }

    pub(super) fn up_next_key(&mut self, key: Key) -> Outcome {
        let focus = match key {
            Key::Left => UpNextButton::PlayNow,
            Key::Right => UpNextButton::Cancel,
            Key::Ok => {
                return Outcome::Command(match self.card.focus {
                    UpNextButton::PlayNow => Command::PlayNext,
                    UpNextButton::Cancel => Command::CancelUpNext,
                })
            }
            Key::Back => return Outcome::Command(Command::CancelUpNext),
            _ => return Outcome::Consumed,
        };
        if focus == self.card.focus {
            Outcome::Consumed
        } else {
            self.card.focus = focus;
            Outcome::Changed
        }
    }

    pub(super) fn draw_up_next(&self, r: &mut Renderer, now: Instant) {
        let Some(m) = &self.st.up_next else {
            return;
        };
        // An open OSD picker (audio, subtitles, channels) would run under the card.
        if self.picker.is_some() {
            return;
        }
        let a = self.card.fade.get(now);
        if a <= 0.0 {
            return;
        }
        let owns = self.card_owns_keys();
        // Low while the OSD is hidden (the usual case: the card hides it), lifted above the
        // title block while the viewer has the OSD up.
        let bottom = if self.visible {
            BOTTOM_OVER_OSD
        } else {
            BOTTOM_ALONE
        };
        r.set_opacity(a);
        let card = Rect::new(CANVAS_W - MARGIN - CARD_W, bottom - CARD_H, CARD_W, CARD_H);
        r.fill(card, 20.0, c::DIM_BG);

        let thumb = Rect::new(card.x + PAD, card.y + PAD, THUMB_W, THUMB_H);
        r.fill(thumb, 12.0, c::CARD);
        if !m.thumb.is_empty() {
            let req = ImageReq::file(
                &m.thumb,
                THUMB_W as u32,
                THUMB_H as u32,
                Fit::Cover { fx: 50, fy: 50 },
            );
            r.image(&req, thumb, 12.0, Color::WHITE);
        }

        let x = thumb.right() + 28.0;
        r.label(
            Rect::new(x, card.y + PAD, TEXT_W, 30.0),
            "Up next",
            &style(Weight::Medium, 22.0, c::MUTED),
            Align::Left,
        );
        let line = match (m.label.is_empty(), m.title.is_empty()) {
            (false, false) => format!("{} · {}", m.label, m.title),
            (false, true) => m.label.clone(),
            _ => m.title.clone(),
        };
        r.label(
            Rect::new(x, card.y + PAD + 32.0, TEXT_W, 38.0),
            &line,
            &style(Weight::SemiBold, 28.0, c::TEXT),
            Align::Left,
        );
        if let Some(n) = m.countdown {
            r.label(
                Rect::new(x, card.y + PAD + 74.0, TEXT_W, 30.0),
                &format!("Playing in {n}"),
                &style(Weight::Medium, 22.0, c::ACCENT),
                Align::Left,
            );
        }
        let by = thumb.bottom() - BTN_H;
        let w = pill(
            r,
            x,
            by,
            BTN_H,
            "Play now",
            owns && self.card.focus == UpNextButton::PlayNow,
            false,
        );
        pill(
            r,
            x + w + 14.0,
            by,
            BTN_H,
            "Cancel",
            owns && self.card.focus == UpNextButton::Cancel,
            false,
        );
        r.set_opacity(1.0);
    }
}

/// An episode 20 s from its end with the card up, 7 s left.
pub fn sample_state(art_dir: &str) -> PlaybackState {
    let mut st = super::sample_state();
    st.position = st.duration - 20.0;
    st.up_next = Some(UpNextModel {
        title: "The Fog Comes In".into(),
        label: "S1 · E8".into(),
        thumb: format!("{art_dir}/ep1.jpg"),
        countdown: Some(7),
    });
    st
}

/// The card over playback (OSD hidden).
pub fn sample(art_dir: &str) -> Box<dyn crate::Screen> {
    use crate::Screen;
    let now = Instant::now();
    let mut osd = Osd::new(super::sample_state(), now);
    let st = sample_state(art_dir);
    osd.set_state(st);
    osd.tick(now);
    Box::new(osd)
}
