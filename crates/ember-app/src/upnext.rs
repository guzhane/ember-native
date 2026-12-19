//! Up-next timing (docs/specs/profiles-autoplay/spec.md §3), kept free of the player and the
//! UI so it can be tested on its own. The shell feeds it the playing episode's position and
//! the loop's ticks, and acts on the [`Step`]s it returns: show / hide the card
//! (`PlaybackState::up_next`), update its countdown, or advance to the next episode.

use std::time::{Duration, Instant};

/// The card appears when this much (or less) of the episode is left.
pub const LEAD_SECS: f64 = 30.0;
/// Seconds the card counts down before the next episode starts.
pub const COUNTDOWN_SECS: u8 = 10;
/// Shorter items (or an unknown duration) never get a card.
pub const MIN_DURATION_SECS: f64 = 120.0;
const SECOND: Duration = Duration::from_secs(1);

/// What the shell must do after feeding the clock.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    Nothing,
    /// Show the card with this countdown.
    Show(u8),
    /// The countdown moved.
    Countdown(u8),
    /// Hide the card (sought back out of the lead window); it may come back.
    Hide,
    /// Countdown reached 0: stop, mark finished, play the next episode.
    Advance,
}

#[derive(Clone, Debug)]
pub struct UpNextClock {
    /// Autoplay is on for the profile and there is a next episode.
    enabled: bool,
    shown: bool,
    cancelled: bool,
    countdown: u8,
    /// When the countdown moves next (only while shown).
    next_tick: Option<Instant>,
}

impl UpNextClock {
    pub fn new(enabled: bool) -> Self {
        UpNextClock {
            enabled,
            shown: false,
            cancelled: false,
            countdown: COUNTDOWN_SECS,
            next_tick: None,
        }
    }

    #[cfg(test)]
    pub fn shown(&self) -> bool {
        self.shown
    }

    /// A position update. `dur` is the episode's duration (0 when unknown).
    pub fn on_position(&mut self, pos: f64, dur: f64, now: Instant) -> Step {
        if !self.enabled || self.cancelled {
            return Step::Nothing;
        }
        let remaining = dur - pos;
        let in_window = dur >= MIN_DURATION_SECS && remaining <= LEAD_SECS;
        match (self.shown, in_window) {
            (false, true) => {
                self.shown = true;
                self.countdown = COUNTDOWN_SECS;
                self.next_tick = Some(now + SECOND);
                Step::Show(self.countdown)
            }
            (true, false) => {
                self.shown = false;
                self.next_tick = None;
                Step::Hide
            }
            _ => Step::Nothing,
        }
    }

    /// A loop tick. While `paused` the countdown holds (its deadline moves on, so it never
    /// sits in the past).
    pub fn on_tick(&mut self, now: Instant, paused: bool) -> Step {
        let Some(t) = self.next_tick.filter(|t| now >= *t) else {
            return Step::Nothing;
        };
        if !self.shown {
            self.next_tick = None;
            return Step::Nothing;
        }
        self.next_tick = Some(now.max(t) + SECOND);
        if paused {
            return Step::Nothing;
        }
        self.countdown = self.countdown.saturating_sub(1);
        if self.countdown == 0 {
            self.shown = false;
            self.next_tick = None;
            return Step::Advance;
        }
        Step::Countdown(self.countdown)
    }

    /// The viewer's Cancel: no card for the rest of this episode.
    pub fn cancel(&mut self) {
        self.cancelled = true;
        self.shown = false;
        self.next_tick = None;
    }

    /// A real end of file (never an error end): advance only when the card is up.
    pub fn on_eof(&self) -> bool {
        self.enabled && self.shown && !self.cancelled
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.next_tick
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUR: f64 = 1500.0;

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn appears_at_thirty_seconds_left() {
        let t0 = Instant::now();
        let mut c = UpNextClock::new(true);
        assert_eq!(c.on_position(DUR - 31.0, DUR, t0), Step::Nothing);
        assert_eq!(c.on_position(DUR - 30.0, DUR, t0), Step::Show(10));
        assert_eq!(c.on_position(DUR - 29.0, DUR, t0), Step::Nothing, "once");
        assert!(c.shown());
        assert_eq!(c.deadline(), Some(at(t0, 1000)));
    }

    #[test]
    fn never_for_short_items_or_unknown_duration() {
        let t0 = Instant::now();
        let mut c = UpNextClock::new(true);
        assert_eq!(c.on_position(100.0, 119.0, t0), Step::Nothing);
        assert_eq!(c.on_position(5.0, 0.0, t0), Step::Nothing);
        assert_eq!(c.on_position(95.0, 120.0, t0), Step::Show(10));
    }

    #[test]
    fn autoplay_off_never_shows_or_advances() {
        let t0 = Instant::now();
        let mut c = UpNextClock::new(false);
        assert_eq!(c.on_position(DUR - 5.0, DUR, t0), Step::Nothing);
        assert_eq!(c.on_tick(at(t0, 20_000), false), Step::Nothing);
        assert!(!c.on_eof());
        assert_eq!(c.deadline(), None);
    }

    #[test]
    fn countdown_ten_to_zero_advances() {
        let t0 = Instant::now();
        let mut c = UpNextClock::new(true);
        c.on_position(DUR - 20.0, DUR, t0);
        assert_eq!(c.on_tick(at(t0, 999), false), Step::Nothing, "not due yet");
        for n in (1..10).rev() {
            let t = c.deadline().unwrap();
            assert_eq!(c.on_tick(t, false), Step::Countdown(n));
        }
        let t = c.deadline().unwrap();
        assert_eq!(c.on_tick(t, false), Step::Advance);
        assert_eq!(c.deadline(), None);
        assert_eq!(c.on_tick(at(t0, 60_000), false), Step::Nothing, "once");
    }

    #[test]
    fn paused_countdown_holds_and_its_deadline_moves_on() {
        let t0 = Instant::now();
        let mut c = UpNextClock::new(true);
        c.on_position(DUR - 20.0, DUR, t0);
        let late = at(t0, 5_000);
        assert_eq!(c.on_tick(late, true), Step::Nothing);
        assert!(c.deadline().unwrap() > late, "never a deadline in the past");
        assert_eq!(c.on_tick(c.deadline().unwrap(), false), Step::Countdown(9));
    }

    #[test]
    fn cancel_suppresses_for_the_rest_of_the_episode() {
        let t0 = Instant::now();
        let mut c = UpNextClock::new(true);
        c.on_position(DUR - 25.0, DUR, t0);
        c.cancel();
        assert!(!c.shown());
        assert_eq!(c.deadline(), None);
        assert_eq!(c.on_position(DUR - 10.0, DUR, t0), Step::Nothing);
        // Even a seek back and forward again.
        assert_eq!(c.on_position(100.0, DUR, t0), Step::Nothing);
        assert_eq!(c.on_position(DUR - 10.0, DUR, t0), Step::Nothing);
        assert!(!c.on_eof(), "EOF after Cancel behaves as today");
    }

    #[test]
    fn seeking_back_hides_and_resets() {
        let t0 = Instant::now();
        let mut c = UpNextClock::new(true);
        c.on_position(DUR - 25.0, DUR, t0);
        c.on_tick(c.deadline().unwrap(), false);
        assert_eq!(c.on_position(DUR - 300.0, DUR, t0), Step::Hide);
        assert!(!c.shown());
        assert_eq!(c.deadline(), None);
        assert_eq!(
            c.on_position(DUR - 30.0, DUR, at(t0, 9_000)),
            Step::Show(10),
            "comes back with a fresh countdown"
        );
    }

    #[test]
    fn eof_advances_only_while_the_card_shows() {
        let t0 = Instant::now();
        let mut c = UpNextClock::new(true);
        assert!(!c.on_eof(), "an early EOF (dropped stream) never advances");
        c.on_position(DUR - 10.0, DUR, t0);
        assert!(c.on_eof());
        c.on_position(10.0, DUR, t0);
        assert!(!c.on_eof(), "hidden again after a seek back");
    }
}
