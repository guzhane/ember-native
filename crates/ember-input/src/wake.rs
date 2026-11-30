//! Turning the display back on: a pure retry schedule, so `cec.rs` keeps sending
//! `<Image View On>` until the TV acknowledges it or reports that it is on.
//!
//! Why retry: after our `<Standby>` the owner's projector goes into a deep standby in which it
//! stops acknowledging CEC for a while (seen as NACKs), and the soundbar between us and the
//! projector may take seconds to pass the bus through again. One frame is then simply lost. We
//! try every [`RETRY_EVERY`] for [`RETRY_FOR`], then give up with a log line (the projector's
//! own standby / HDMI-CEC setting then decides, which no frame can change).

use std::time::{Duration, Instant};

pub const RETRY_EVERY: Duration = Duration::from_secs(1);
pub const RETRY_FOR: Duration = Duration::from_secs(12);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    /// Send attempt `n` (1-based) now.
    Send(u32),
    /// The window ran out after `n` attempts without an answer.
    GaveUp(u32),
}

#[derive(Debug)]
pub struct Wake {
    next: Option<Instant>,
    until: Instant,
    tries: u32,
}

impl Default for Wake {
    fn default() -> Self {
        Wake {
            next: None,
            until: Instant::now(),
            tries: 0,
        }
    }
}

impl Wake {
    /// Start (or restart) waking: the first attempt is due at once.
    pub fn start(&mut self, now: Instant) {
        self.next = Some(now);
        self.until = now + RETRY_FOR;
        self.tries = 0;
    }

    /// The TV answered (acknowledged `<Image View On>`, or reported "on"), or we went to standby
    /// again: stop. Returns the attempts made if a wake was running.
    pub fn done(&mut self) -> Option<u32> {
        self.next.take().map(|_| self.tries)
    }

    pub fn active(&self) -> bool {
        self.next.is_some()
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.next
    }

    pub fn take_due(&mut self, now: Instant) -> Step {
        match self.next {
            Some(t) if t <= now => {
                if now >= self.until {
                    self.next = None;
                    Step::GaveUp(self.tries)
                } else {
                    self.tries += 1;
                    self.next = Some(now + RETRY_EVERY);
                    Step::Send(self.tries)
                }
            }
            _ => Step::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_until_answered() {
        let t0 = Instant::now();
        let mut w = Wake::default();
        assert_eq!(w.take_due(t0), Step::Nothing);
        w.start(t0);
        assert_eq!(w.take_due(t0), Step::Send(1));
        assert_eq!(w.take_due(t0), Step::Nothing);
        assert_eq!(w.deadline(), Some(t0 + RETRY_EVERY));
        assert_eq!(w.take_due(t0 + RETRY_EVERY), Step::Send(2));
        assert_eq!(w.done(), Some(2));
        assert_eq!(w.take_due(t0 + RETRY_EVERY * 5), Step::Nothing);
        assert_eq!(w.done(), None);
    }

    #[test]
    fn gives_up_after_the_window() {
        let t0 = Instant::now();
        let mut w = Wake::default();
        w.start(t0);
        let mut t = t0;
        let mut sends = 0;
        loop {
            match w.take_due(t) {
                Step::Send(_) => sends += 1,
                Step::GaveUp(n) => {
                    assert_eq!(n, sends);
                    break;
                }
                Step::Nothing => {}
            }
            t += Duration::from_millis(250);
            assert!(t < t0 + RETRY_FOR * 2, "never gave up");
        }
        assert_eq!(sends, 12);
        assert!(!w.active());
    }
}
