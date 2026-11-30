//! When to re-claim our CEC logical address: a pure state machine, so the retry is testable
//! without an adapter. `cec.rs` feeds it adapter state and does the ioctls.
//!
//! **Why.** The kernel claims an address once (on `S_LOG_ADDRS`, or by itself when the physical
//! address turns valid again after an HDMI hotplug) and never retries. On the Pi the claim
//! sometimes fails outright: every poll of LA 4, 8 and 11 ends with a bus error
//! (`tx_status` 0x30) within ~4 ms, `cec_config_log_addr` reads that as "address in use", and
//! the adapter is left unconfigured with a valid physical address (no TV remote) until something
//! claims again. Seen right after the HDMI "plugin" that follows a sink power-up, and once on a
//! plain service restart.
//!
//! **Rule.** Whenever the physical address is valid and no logical address is claimed, check
//! again after [`SETTLE`] (a normal claim takes well under a second). Still unclaimed: clear and
//! re-issue `S_LOG_ADDRS` after a backoff of [`RETRY_MIN`], doubling to [`RETRY_MAX`], reset by a
//! successful claim. `EBUSY` from the re-issue means the kernel is still configuring: look again
//! after [`BUSY_RECHECK`] without growing the backoff. An invalid physical address disarms it:
//! the kernel claims by itself when the address comes back, and that claim is checked again.

use std::time::{Duration, Instant};

/// How long a claim may take before an unconfigured adapter counts as a failed claim.
pub const SETTLE: Duration = Duration::from_secs(2);
pub const RETRY_MIN: Duration = Duration::from_secs(1);
pub const RETRY_MAX: Duration = Duration::from_secs(60);
pub const BUSY_RECHECK: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Claimed, or nothing to claim (no valid physical address).
    Idle,
    /// A claim is (maybe) in flight: look at the adapter at this instant.
    Verify(Instant),
    /// The claim failed: re-issue at this instant.
    Wait(Instant),
}

#[derive(Debug)]
pub struct Claim {
    phase: Phase,
    backoff: Duration,
    /// Re-claims since the last success, for logging.
    attempts: u32,
}

/// What the caller should do when the deadline passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    /// Clear and re-issue `S_LOG_ADDRS`, then report how it went
    /// ([`Claim::issued`], [`Claim::busy`] or [`Claim::failed`]).
    Reclaim,
}

impl Default for Claim {
    fn default() -> Self {
        Claim {
            phase: Phase::Idle,
            backoff: RETRY_MIN,
            attempts: 0,
        }
    }
}

impl Claim {
    /// When [`Claim::poll`] next has work.
    pub fn deadline(&self) -> Option<Instant> {
        match self.phase {
            Phase::Idle => None,
            Phase::Verify(t) | Phase::Wait(t) => Some(t),
        }
    }

    /// Re-claims since the last success.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    /// Current backoff (the wait before the next re-claim if this one fails too).
    pub fn backoff(&self) -> Duration {
        self.backoff
    }

    /// `S_LOG_ADDRS` was issued (at open, or a re-claim): check the result after [`SETTLE`].
    pub fn issued(&mut self, now: Instant) {
        self.phase = Phase::Verify(now + SETTLE);
    }

    /// The re-issue got `EBUSY`: the kernel is still configuring.
    pub fn busy(&mut self, now: Instant) {
        self.phase = Phase::Wait(now + BUSY_RECHECK);
    }

    /// The re-issue failed with another error: try again after the backoff.
    pub fn failed(&mut self, now: Instant) {
        self.wait(now);
    }

    /// An adapter state change (`STATE_CHANGE` event).
    pub fn state_change(&mut self, pa_valid: bool, mask: u16, now: Instant) {
        if mask != 0 {
            self.success();
        } else if !pa_valid {
            self.phase = Phase::Idle;
        } else if self.phase == Phase::Idle {
            // Lost the address with the physical address valid, or the address just became
            // valid: the kernel is (re)claiming by itself. Check that it worked.
            self.phase = Phase::Verify(now + SETTLE);
        }
    }

    /// The deadline passed (or not yet: then nothing happens). `mask` and `pa_valid` are the
    /// adapter's state queried right now.
    pub fn poll(&mut self, pa_valid: bool, mask: u16, now: Instant) -> Step {
        let Some(t) = self.deadline() else {
            return Step::Nothing;
        };
        if now < t {
            return Step::Nothing;
        }
        if mask != 0 {
            self.success();
            return Step::Nothing;
        }
        if !pa_valid {
            self.phase = Phase::Idle;
            return Step::Nothing;
        }
        match self.phase {
            Phase::Verify(_) => {
                self.wait(now);
                Step::Nothing
            }
            Phase::Wait(_) => {
                self.attempts += 1;
                Step::Reclaim
            }
            Phase::Idle => Step::Nothing,
        }
    }

    fn wait(&mut self, now: Instant) {
        self.phase = Phase::Wait(now + self.backoff);
        self.backoff = (self.backoff * 2).min(RETRY_MAX);
    }

    fn success(&mut self) {
        self.phase = Phase::Idle;
        self.backoff = RETRY_MIN;
        self.attempts = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }
    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn successful_claim_needs_nothing() {
        let t0 = Instant::now();
        let mut c = Claim::default();
        c.issued(t0);
        assert_eq!(c.deadline(), Some(t0 + SETTLE));
        // The STATE_CHANGE with our address arrives: disarmed.
        c.state_change(true, 0x10, t0 + ms(150));
        assert_eq!(c.deadline(), None);
        assert_eq!(c.poll(true, 0x10, t0 + s(10)), Step::Nothing);
    }

    #[test]
    fn failed_claim_retries_with_doubling_backoff_then_resets() {
        let t0 = Instant::now();
        let mut c = Claim::default();
        c.issued(t0);
        // The unconfigured event changes nothing while a check is pending.
        c.state_change(true, 0, t0 + ms(100));
        assert_eq!(c.deadline(), Some(t0 + SETTLE));
        assert_eq!(c.poll(true, 0, t0 + ms(1999)), Step::Nothing);
        // Still unclaimed after SETTLE: wait 1 s, then re-claim.
        let mut now = t0 + SETTLE;
        assert_eq!(c.poll(true, 0, now), Step::Nothing);
        let mut waits = Vec::new();
        for _ in 0..9 {
            let at = c.deadline().unwrap();
            waits.push((at - now).as_secs());
            now = at;
            assert_eq!(c.poll(true, 0, now), Step::Reclaim);
            c.issued(now);
            now += SETTLE;
            assert_eq!(c.poll(true, 0, now), Step::Nothing);
        }
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(c.attempts(), 9);
        // The next one works: back to the start.
        let at = c.deadline().unwrap();
        assert_eq!(c.poll(true, 0, at), Step::Reclaim);
        c.issued(at);
        c.state_change(true, 0x10, at + ms(200));
        assert_eq!(c.deadline(), None);
        assert_eq!(c.attempts(), 0);
        assert_eq!(c.backoff(), RETRY_MIN);
    }

    #[test]
    fn kernel_reclaim_after_hotplug_is_checked() {
        // Claimed; the sink re-plugs (PA invalid, then valid) and the kernel's own claim fails.
        let t0 = Instant::now();
        let mut c = Claim::default();
        c.state_change(true, 0x10, t0);
        c.state_change(false, 0, t0 + s(1));
        assert_eq!(c.deadline(), None, "no address: nothing to do");
        c.state_change(true, 0, t0 + s(3));
        assert_eq!(c.deadline(), Some(t0 + s(3) + SETTLE));
        assert_eq!(c.poll(true, 0, t0 + s(5)), Step::Nothing);
        assert_eq!(c.poll(true, 0, t0 + s(6)), Step::Reclaim);
    }

    #[test]
    fn busy_rechecks_soon_without_growing_backoff() {
        let t0 = Instant::now();
        let mut c = Claim::default();
        c.issued(t0);
        c.poll(true, 0, t0 + SETTLE);
        let at = c.deadline().unwrap();
        assert_eq!(c.poll(true, 0, at), Step::Reclaim);
        let backoff = c.backoff();
        c.busy(at);
        assert_eq!(c.deadline(), Some(at + BUSY_RECHECK));
        assert_eq!(c.backoff(), backoff);
        // The kernel finished configuring meanwhile: success, nothing to issue.
        assert_eq!(c.poll(true, 0x10, at + BUSY_RECHECK), Step::Nothing);
        assert_eq!(c.deadline(), None);
    }

    #[test]
    fn ioctl_error_backs_off() {
        let t0 = Instant::now();
        let mut c = Claim::default();
        c.issued(t0);
        c.poll(true, 0, t0 + SETTLE);
        let at = c.deadline().unwrap();
        assert_eq!(c.poll(true, 0, at), Step::Reclaim);
        c.failed(at);
        assert_eq!(c.deadline(), Some(at + s(2)));
    }

    #[test]
    fn invalid_physical_address_disarms() {
        let t0 = Instant::now();
        let mut c = Claim::default();
        c.issued(t0);
        assert_eq!(c.poll(false, 0, t0 + SETTLE), Step::Nothing);
        assert_eq!(c.deadline(), None);
        // A pending re-claim is dropped too when the address goes away.
        c.issued(t0);
        c.poll(true, 0, t0 + SETTLE);
        assert!(c.deadline().is_some());
        c.state_change(false, 0, t0 + s(3));
        assert_eq!(c.deadline(), None);
    }
}
