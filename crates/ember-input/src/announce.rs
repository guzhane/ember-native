//! When to claim HDMI-CEC Active Source: a pure state machine, so the policy is testable without
//! an adapter. `cec.rs` feeds it adapter events and sends the frame when [`Announcer::take_due`]
//! says so.
//!
//! **Policy.** The Pi runs 24/7 and many TVs toggle HDMI hotplug when they power on, so
//! announcing on every reconnect would pull the TV (and soundbar) to Ember each time the owner
//! turns it on to watch something else. We announce only:
//! - once after start, when the adapter first becomes ready within [`START_WINDOW`] (a boot
//!   with the TV off does not announce hours later when the TV comes on), and only if the TV
//!   reports that it is on (see **Power gate**);
//! - when the user presses a key on one of our remotes while we are not the active source
//!   (picking up the Ember remote means "show me Ember"), at most every [`USER_ANNOUNCE_GAP`],
//!   and only while the adapter is ready (nothing is queued for later);
//! - when the app asks ([`crate::Input::announce_active_source`]), also behind the power gate;
//! - when the app wakes the display ([`crate::Input::display_wake`], after `<Image View On>`);
//! - in reply to the TV routing to our physical address (`cec_proto::respond`).
//!
//! **Power gate.** Many TVs and projectors power on when they see `<Active Source>` (the owner's
//! projector does), and the Pi restarts at any hour. So the announces nobody asked for at the
//! moment (start, app request) first send `<Give Device Power Status>` to the TV and go ahead
//! only on "on" or "in transition to on"; standby, "in transition to standby" or no reply within
//! [`POWER_REPLY`] skips the announce. A key on our remote is the owner asking for Ember, so it
//! announces without asking. After [`Announcer::suppress`] (the app put the display in standby)
//! nothing announces until a key or [`Announcer::wake`].
//!
//! We track whether we are the active source: set by our own successful `<Active Source>`
//! (including the routing replies), cleared by another device's `<Active Source>`, routing away
//! from us, `<Standby>`, or losing the logical/physical address (a reconnect: whatever the TV
//! shows afterwards isn't known to be us). `<Request Active Source>`, which TVs broadcast on
//! power-on, is answered only while we are active.

use std::time::{Duration, Instant};

/// After start, how long the first "adapter ready" still counts as start and announces.
pub const START_WINDOW: Duration = Duration::from_secs(60);
/// Minimum gap between key-triggered announces, so holding an arrow with no TV listening
/// doesn't flood the bus.
pub const USER_ANNOUNCE_GAP: Duration = Duration::from_secs(5);
/// After [`Announcer::wake`], how long a reconnect still announces: the TV powering up usually
/// toggles HDMI hotplug, which drops our address and can lose the first `<Active Source>`.
pub const WAKE_WINDOW: Duration = Duration::from_secs(20);

/// Delay before announcing after the claim, then between resends. Sent straight after the claim
/// it fails with a bus error on this setup, every time (the kernel's own Report Physical
/// Address / Device Vendor ID broadcasts and the TV's queries are in flight then), while the
/// same frame from `cec-ctl` two seconds later goes through.
pub const DELAYS: [Duration; 4] = [
    Duration::from_millis(500),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(3),
];

/// How long to wait for the TV's `<Report Power Status>` before skipping a gated announce. The
/// projector answers in 70-270 ms.
pub const POWER_REPLY: Duration = Duration::from_millis(1500);

/// What [`Announcer::take_due`] wants sent now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    Nothing,
    /// `<Active Source>`.
    Announce,
    /// `<Give Device Power Status>` to the TV, for a gated announce; report the answer with
    /// [`Announcer::power_status`].
    QueryPower,
    /// A gated announce was dropped: the TV did not answer (log it).
    NoPowerReply,
}

#[derive(Debug)]
pub struct Announcer {
    active: bool,
    /// When to (re)send, and how many entries of [`DELAYS`] are used up.
    due: Option<Instant>,
    attempt: usize,
    /// Announce when the adapter next becomes ready, if that happens before this instant.
    on_ready_until: Option<Instant>,
    /// Whether the `on_ready_until` announce should be power-gated (`true` for start/request,
    /// `false` for `wake`).
    on_ready_gated: bool,
    /// Earliest next key-triggered announce.
    next_user: Option<Instant>,
    /// The pending announce needs the TV to report "on" first (see **Power gate**).
    gated: bool,
    /// Waiting for the TV's power status until this instant.
    power_wait: Option<Instant>,
}

impl Announcer {
    /// `at_start`: announce once the adapter becomes ready within [`START_WINDOW`]. Pass
    /// `false` when reopening an adapter that went away (a reconnect, not a start).
    pub fn new(at_start: bool, now: Instant) -> Announcer {
        Announcer {
            active: false,
            due: None,
            attempt: 0,
            on_ready_until: at_start.then(|| now + START_WINDOW),
            on_ready_gated: true,
            next_user: None,
            gated: false,
            power_wait: None,
        }
    }

    /// Whether we are the active source as far as we know.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// When [`Announcer::take_due`] next has work.
    pub fn deadline(&self) -> Option<Instant> {
        [self.due, self.power_wait].into_iter().flatten().min()
    }

    /// The adapter gained or lost a usable address (logical claimed and physical valid).
    pub fn ready_changed(&mut self, ready: bool, now: Instant) {
        if ready {
            if self.on_ready_until.take().is_some_and(|t| now <= t) {
                self.attempt = 0;
                self.gated = self.on_ready_gated;
                self.schedule(now);
            }
        } else {
            self.cancel();
            self.active = false;
        }
    }

    /// Result of one of our `<Active Source>` transmits.
    /// Returns `false` for a failure that gets no resend (the caller logs it).
    pub fn tx_result(&mut self, ok: bool, ready: bool, now: Instant) -> bool {
        if ok {
            self.active = true;
            self.due = None;
            return true;
        }
        if ready && self.due.is_none() && self.attempt < DELAYS.len() {
            self.schedule(now);
            return true;
        }
        false
    }

    /// Result of our `<Give Device Power Status>` transmit. A failure is resent on the
    /// [`DELAYS`] schedule (it shares the announce's budget); `false` when it is given up.
    pub fn power_query_tx(&mut self, ok: bool, ready: bool, now: Instant) -> bool {
        if ok || self.power_wait.take().is_none() {
            return true;
        }
        if ready && self.due.is_none() && self.attempt < DELAYS.len() {
            self.schedule(now);
            return true;
        }
        self.gated = false;
        false
    }

    /// The TV reported its power status (`on`: on or in transition to on). Returns
    /// `Some(announce)` when this decided a gated announce, `None` when nothing was waiting.
    pub fn power_status(&mut self, on: bool, now: Instant) -> Option<bool> {
        self.power_wait.take()?;
        self.gated = false;
        if on {
            self.due = Some(now);
        }
        Some(on)
    }

    /// What a received frame said about the active source (`cec_proto::source_update`).
    pub fn source_update(&mut self, update: Option<bool>) {
        match update {
            Some(true) => self.active = true,
            Some(false) => {
                self.active = false;
                self.cancel();
            }
            None => {}
        }
    }

    /// A key arrived on one of our remotes. Not gated: the owner wants Ember on screen.
    pub fn user_activity(&mut self, ready: bool, now: Instant) {
        if self.active || !ready {
            return;
        }
        let pending = self.due.is_some() || self.power_wait.is_some();
        if pending && !self.gated {
            return;
        }
        if self.next_user.is_some_and(|t| now < t) {
            return;
        }
        self.next_user = Some(now + USER_ANNOUNCE_GAP);
        self.power_wait = None;
        self.announce_now(now);
    }

    /// The app asked: announce now, or when the adapter becomes ready within [`START_WINDOW`].
    /// Gated on the TV being on either way.
    pub fn request(&mut self, ready: bool, now: Instant) {
        if ready {
            self.power_wait = None;
            self.announce_now(now);
            self.gated = true;
        } else {
            self.on_ready_until = Some(now + START_WINDOW);
            self.on_ready_gated = true;
        }
    }

    /// The app put the display in standby: drop anything pending (including the start announce)
    /// so nothing wakes it until a key or [`Announcer::wake`].
    pub fn suppress(&mut self) {
        self.cancel();
        self.on_ready_until = None;
        self.active = false;
    }

    /// The app woke the display (`<Image View On>` just went out): announce now, ungated.
    /// Without a usable address (the display in deep standby dropped HDMI hotplug), announce
    /// when the address comes back within [`WAKE_WINDOW`].
    pub fn wake(&mut self, ready: bool, now: Instant) {
        if ready {
            self.power_wait = None;
            self.announce_now(now);
        }
        self.on_ready_until = Some(now + WAKE_WINDOW);
        self.on_ready_gated = false;
    }

    /// What to send now.
    pub fn take_due(&mut self, ready: bool, now: Instant) -> Due {
        if self.power_wait.is_some_and(|t| t <= now) {
            self.power_wait = None;
            self.gated = false;
            return Due::NoPowerReply;
        }
        if self.due.is_some_and(|t| t <= now) {
            self.due = None;
            if !ready {
                self.gated = false;
                return Due::Nothing;
            }
            if self.gated {
                self.power_wait = Some(now + POWER_REPLY);
                return Due::QueryPower;
            }
            return Due::Announce;
        }
        Due::Nothing
    }

    fn announce_now(&mut self, now: Instant) {
        // The first resend uses the second delay.
        self.attempt = 1;
        self.gated = false;
        self.due = Some(now);
    }

    fn cancel(&mut self) {
        self.due = None;
        self.power_wait = None;
        self.gated = false;
    }

    fn schedule(&mut self, now: Instant) {
        self.due = Some(now + DELAYS[self.attempt]);
        self.attempt += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Run until nothing is due; returns how many frames were sent, each failing. Gated
    /// announces get an "on" power report.
    fn send_all_failing(a: &mut Announcer) -> usize {
        let mut sent = 0;
        while let Some(now) = a.deadline() {
            match a.take_due(true, now) {
                Due::QueryPower => {
                    a.power_status(true, now + ms(100));
                }
                Due::Announce => {
                    sent += 1;
                    a.tx_result(false, true, now);
                }
                d => panic!("{d:?}"),
            }
        }
        sent
    }

    #[test]
    fn announces_once_at_start_if_the_tv_is_on() {
        let t0 = Instant::now();
        let mut a = Announcer::new(true, t0);
        a.ready_changed(true, t0 + ms(100));
        assert_eq!(a.deadline(), Some(t0 + ms(600)));
        assert_eq!(a.take_due(true, t0 + ms(599)), Due::Nothing);
        // Ask the TV first.
        assert_eq!(a.take_due(true, t0 + ms(600)), Due::QueryPower);
        assert_eq!(a.deadline(), Some(t0 + ms(600) + POWER_REPLY));
        assert_eq!(a.power_status(true, t0 + ms(800)), Some(true));
        assert_eq!(a.take_due(true, t0 + ms(800)), Due::Announce);
        a.tx_result(true, true, t0 + ms(810));
        assert!(a.is_active());
        // HDMI reconnect (TV power cycle): no announce, and no longer active.
        a.ready_changed(false, t0 + ms(5000));
        assert!(!a.is_active());
        a.ready_changed(true, t0 + ms(6000));
        assert_eq!(a.deadline(), None);
    }

    #[test]
    fn start_announce_skipped_when_tv_in_standby_or_silent() {
        let t0 = Instant::now();
        let mut a = Announcer::new(true, t0);
        a.ready_changed(true, t0);
        assert_eq!(a.take_due(true, t0 + ms(500)), Due::QueryPower);
        assert_eq!(a.power_status(false, t0 + ms(700)), Some(false));
        assert_eq!(a.deadline(), None);
        // A later report decides nothing.
        assert_eq!(a.power_status(true, t0 + ms(900)), None);
        assert_eq!(a.deadline(), None);

        let mut a = Announcer::new(true, t0);
        a.ready_changed(true, t0);
        assert_eq!(a.take_due(true, t0 + ms(500)), Due::QueryPower);
        let late = t0 + ms(500) + POWER_REPLY;
        assert_eq!(a.take_due(true, late - ms(1)), Due::Nothing);
        assert_eq!(a.take_due(true, late), Due::NoPowerReply);
        assert_eq!(a.deadline(), None);
        assert_eq!(a.power_status(true, late + ms(10)), None);
        assert_eq!(a.deadline(), None);
    }

    #[test]
    fn power_query_resends_then_gives_up() {
        let t0 = Instant::now();
        let mut a = Announcer::new(true, t0);
        a.ready_changed(true, t0);
        let mut queries = 0;
        while let Some(now) = a.deadline() {
            assert_eq!(a.take_due(true, now), Due::QueryPower);
            queries += 1;
            a.power_query_tx(false, true, now + ms(5));
        }
        assert_eq!(queries, 4);
        assert!(!a.is_active());
    }

    #[test]
    fn start_announce_resends_then_gives_up() {
        let t0 = Instant::now();
        let mut a = Announcer::new(true, t0);
        a.ready_changed(true, t0);
        // First send plus three resends.
        assert_eq!(send_all_failing(&mut a), 4);
        assert!(!a.is_active());
    }

    #[test]
    fn boot_with_tv_off_does_not_announce_later() {
        let t0 = Instant::now();
        let mut a = Announcer::new(true, t0);
        a.ready_changed(true, t0 + START_WINDOW + ms(1));
        assert_eq!(a.deadline(), None);
    }

    #[test]
    fn reopen_is_not_a_start() {
        let t0 = Instant::now();
        let mut a = Announcer::new(false, t0);
        a.ready_changed(true, t0 + ms(10));
        assert_eq!(a.deadline(), None);
    }

    #[test]
    fn key_announces_when_not_active_and_rate_limits() {
        let t0 = Instant::now();
        let mut a = Announcer::new(false, t0);
        // No TV: a key does nothing, and nothing fires later.
        a.user_activity(false, t0);
        assert_eq!(a.deadline(), None);
        a.ready_changed(true, t0 + ms(10));
        a.user_activity(true, t0 + ms(20));
        assert_eq!(a.deadline(), Some(t0 + ms(20)));
        // Failing: sent at once, then three resends, never gated.
        assert_eq!(send_all_failing(&mut a), 4);
        // Within the gap: ignored. After it: announces again.
        a.user_activity(true, t0 + ms(3000));
        assert_eq!(a.deadline(), None);
        a.user_activity(true, t0 + ms(20) + USER_ANNOUNCE_GAP);
        assert!(a.deadline().is_some());
        assert_eq!(
            a.take_due(true, t0 + ms(20) + USER_ANNOUNCE_GAP),
            Due::Announce
        );
        a.tx_result(true, true, t0 + ms(6000));
        assert!(a.is_active());
        // Active: keys never announce.
        a.user_activity(true, t0 + ms(60_000));
        assert_eq!(a.deadline(), None);
        // Another device takes over: the next key (after the gap) claims it back.
        a.source_update(Some(false));
        assert!(!a.is_active());
        a.user_activity(true, t0 + ms(60_000));
        assert!(a.deadline().is_some());
    }

    #[test]
    fn key_overrides_a_gated_start_announce() {
        let t0 = Instant::now();
        let mut a = Announcer::new(true, t0);
        a.ready_changed(true, t0);
        assert_eq!(a.take_due(true, t0 + ms(500)), Due::QueryPower);
        // The owner presses a key while we wait for the TV: announce at once.
        a.user_activity(true, t0 + ms(600));
        assert_eq!(a.take_due(true, t0 + ms(600)), Due::Announce);
        // The late power report changes nothing.
        assert_eq!(a.power_status(false, t0 + ms(700)), None);
    }

    #[test]
    fn explicit_request_is_gated() {
        let t0 = Instant::now();
        let mut a = Announcer::new(false, t0);
        // Not ready yet: fires when it becomes ready, within the window.
        a.request(false, t0);
        a.ready_changed(true, t0 + ms(1000));
        assert!(a.deadline().is_some());
        assert_eq!(a.take_due(true, t0 + ms(1500)), Due::QueryPower);
        a.power_status(true, t0 + ms(1600));
        assert_eq!(a.take_due(true, t0 + ms(1600)), Due::Announce);
        a.tx_result(true, true, t0 + ms(1600));
        // Ready: at once (after the power check), even if we believe we are active.
        a.request(true, t0 + ms(2000));
        assert_eq!(a.deadline(), Some(t0 + ms(2000)));
        assert_eq!(a.take_due(true, t0 + ms(2000)), Due::QueryPower);
    }

    #[test]
    fn suppress_and_wake() {
        let t0 = Instant::now();
        let mut a = Announcer::new(true, t0);
        // Display put in standby before the start announce: no announce on ready, ever.
        a.suppress();
        a.ready_changed(true, t0 + ms(100));
        assert_eq!(a.deadline(), None);
        // A pending one is dropped too.
        let mut a = Announcer::new(true, t0);
        a.ready_changed(true, t0);
        a.suppress();
        assert_eq!(a.deadline(), None);
        // Wake: ungated, now; nothing without an address.
        a.wake(false, t0 + ms(200));
        assert_eq!(a.deadline(), None);
        // ... but the address coming back (hotplug) within the window announces ungated.
        let mut b = Announcer::new(false, t0);
        b.suppress();
        b.wake(false, t0);
        b.ready_changed(true, t0 + ms(4000));
        assert_eq!(b.take_due(true, t0 + ms(4500)), Due::Announce);
        a.wake(true, t0 + ms(300));
        assert_eq!(a.take_due(true, t0 + ms(300)), Due::Announce);
        // The TV powering up drops our address: announce again ungated on the reconnect.
        a.ready_changed(false, t0 + ms(1000));
        a.ready_changed(true, t0 + ms(3000));
        assert_eq!(a.take_due(true, t0 + ms(3500)), Due::Announce);
    }

    #[test]
    fn routing_and_standby() {
        let t0 = Instant::now();
        let mut a = Announcer::new(false, t0);
        a.source_update(Some(true));
        assert!(a.is_active());
        a.source_update(None);
        assert!(a.is_active());
        a.source_update(Some(false));
        assert!(!a.is_active());
        // A pending announce is cancelled when someone else takes over.
        a.ready_changed(true, t0);
        a.request(true, t0);
        a.source_update(Some(false));
        assert_eq!(a.deadline(), None);
    }

    #[test]
    fn due_while_unready_is_dropped() {
        let t0 = Instant::now();
        let mut a = Announcer::new(false, t0);
        a.wake(true, t0);
        assert_eq!(a.take_due(false, t0), Due::Nothing);
        assert_eq!(a.deadline(), None);
    }
}
