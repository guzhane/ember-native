//! Display power (SPEC §5 "Display power"): after `[display] idle_standby_mins` without a
//! remote key on the menus, the projector and soundbar go to standby over HDMI-CEC; the first
//! key afterwards wakes them and is otherwise swallowed. Never while a video plays (paused
//! counts as playing). The appliance itself keeps running.
//!
//! [`Idle`] is the pure state machine (no I/O, unit-tested); the shell applies its effects
//! through [`DisplayPower`] (CEC on the Pi, a log line on the desktop). The timer is a
//! deadline in the event loop, never a poll: while asleep the machine has no deadline at all.

use std::time::{Duration, Instant};

/// The projector + soundbar power switch.
pub trait DisplayPower {
    /// Put the display (and the soundbar) into standby. Returns at once.
    fn standby(&self);
    /// Wake them and make us the active source. Returns at once.
    fn wake(&self);
    /// The display's last known power state, `None` when it cannot be told.
    fn power(&self) -> Option<bool> {
        None
    }

    /// Whether [`DisplayPower::power`] can ever be known (CEC is running), even if it is not
    /// known right now.
    fn can_report(&self) -> bool {
        false
    }

    /// Ask the display for its power state again; the answer shows in `power()` later.
    fn refresh_power(&self) {}
}

/// While asleep, when to look at the display's power state first (so the owner turning it on
/// with its own remote is noticed): whenever the state can be told at all, known yet or not.
/// The state at the moment of standby is often still unknown (no answer yet, or the CEC
/// address is being re-claimed), and arming only on a known state left the poll off for the
/// whole night.
pub fn first_power_check(d: &dyn DisplayPower, now: Instant, every: Duration) -> Option<Instant> {
    d.can_report().then(|| now + every)
}

/// No CEC (desktop, or the remotes are not running): log the transitions only.
pub struct LogOnly;

impl DisplayPower for LogOnly {
    fn standby(&self) {
        eprintln!("ember: display standby (no CEC: logged only)");
    }

    fn wake(&self) {
        eprintln!("ember: display wake (no CEC: logged only)");
    }
}

/// HDMI-CEC through the remotes' backend (`<Standby>` to the TV and audio system; wake is
/// `<Image View On>` + `<Active Source>`). All three return at once.
#[cfg(target_os = "linux")]
impl DisplayPower for ember_input::Input {
    fn standby(&self) {
        self.display_standby();
    }

    fn wake(&self) {
        self.display_wake();
    }

    fn power(&self) -> Option<bool> {
        self.display_power()
    }

    fn can_report(&self) -> bool {
        true
    }

    fn refresh_power(&self) {
        self.query_display_power();
    }
}

#[derive(Debug)]
pub struct Idle {
    /// `None`: never go to standby on our own.
    timeout: Option<Duration>,
    /// Last key, or the moment playback stopped blocking the timer.
    last: Instant,
    /// A video is playing (or paused), or a final Settings action is under way.
    blocked: bool,
    asleep: bool,
    /// Since going to standby the display has reported something other than "on": only an
    /// "on" after that counts as the owner turning it on with its own remote (a stale "on"
    /// right after our standby must not wake us at once).
    seen_off: bool,
}

impl Idle {
    pub fn new(timeout: Option<Duration>, now: Instant) -> Idle {
        Idle {
            timeout: timeout.filter(|t| !t.is_zero()),
            last: now,
            blocked: false,
            asleep: false,
            seen_off: false,
        }
    }

    pub fn asleep(&self) -> bool {
        self.asleep
    }

    pub fn timeout(&self) -> Option<Duration> {
        self.timeout
    }

    /// A key from either remote (or the keyboard). True when it only woke the display: the
    /// caller swallows it (no focus move, no sound).
    pub fn key(&mut self, now: Instant) -> bool {
        self.last = now;
        std::mem::replace(&mut self.asleep, false)
    }

    /// Playback (or a final Settings action) holds the timer; it restarts from the moment
    /// that ends. Call on every loop iteration.
    pub fn set_blocked(&mut self, blocked: bool, now: Instant) {
        if blocked || self.blocked {
            self.last = now;
        }
        self.blocked = blocked;
    }

    /// When the timer runs out, if it is running.
    pub fn deadline(&self) -> Option<Instant> {
        if self.asleep || self.blocked {
            return None;
        }
        self.timeout.map(|t| self.last + t)
    }

    /// True once when the timer has run out: the display is now asleep.
    pub fn expire(&mut self, now: Instant) -> bool {
        if self.deadline().is_some_and(|d| now >= d) {
            self.sleep();
            true
        } else {
            false
        }
    }

    /// Standby now (Settings → Power → Turn off projector, or the timer). True if it was awake.
    pub fn sleep(&mut self) -> bool {
        self.seen_off = false;
        !std::mem::replace(&mut self.asleep, true)
    }

    /// The display was found off at start (it never saw us wake it): asleep without sending
    /// anything. A later "on" report counts as the owner turning it on. True if it was awake.
    pub fn already_off(&mut self) -> bool {
        if self.asleep {
            return false;
        }
        self.asleep = true;
        self.seen_off = true;
        true
    }

    /// The display's power state while asleep. True when it was turned on behind our back (the
    /// projector's own remote): asleep is cleared and the timer restarts from `now`.
    pub fn power_report(&mut self, on: Option<bool>, now: Instant) -> bool {
        if !self.asleep {
            return false;
        }
        match on {
            Some(true) if self.seen_off => {
                self.asleep = false;
                self.last = now;
                true
            }
            Some(true) | None => false,
            Some(false) => {
                self.seen_off = true;
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CEC that has not heard the display's power state (yet).
    struct Unknown;
    impl DisplayPower for Unknown {
        fn standby(&self) {}
        fn wake(&self) {}
        fn can_report(&self) -> bool {
            true
        }
    }

    #[test]
    fn power_poll_arms_without_a_known_state() {
        let t0 = Instant::now();
        let every = Duration::from_secs(60);
        assert_eq!(first_power_check(&Unknown, t0, every), Some(t0 + every));
        assert_eq!(first_power_check(&LogOnly, t0, every), None, "no CEC: nothing to ask");
    }

    const T: Duration = Duration::from_secs(15 * 60);

    fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn keys_reset_the_timer() {
        let t0 = Instant::now();
        let mut i = Idle::new(Some(T), t0);
        assert_eq!(i.deadline(), Some(t0 + T));
        assert!(!i.expire(t0 + T - s(1)));
        assert!(!i.key(t0 + s(600)), "an awake key is not swallowed");
        assert_eq!(i.deadline(), Some(t0 + s(600) + T));
        assert!(!i.expire(t0 + T + s(1)), "the key pushed it back");
        assert!(i.expire(t0 + s(600) + T));
        assert!(i.asleep());
        assert!(!i.expire(t0 + s(600) + T + s(1)), "expires once");
    }

    #[test]
    fn playback_blocks_and_restarts_the_timer() {
        let t0 = Instant::now();
        let mut i = Idle::new(Some(T), t0);
        i.set_blocked(true, t0 + s(60));
        assert_eq!(i.deadline(), None, "no countdown while playing or paused");
        i.set_blocked(true, t0 + s(5000));
        assert!(!i.expire(t0 + s(5000)));
        // Playback ends: the full timeout runs from then.
        i.set_blocked(false, t0 + s(7200));
        assert_eq!(i.deadline(), Some(t0 + s(7200) + T));
        i.set_blocked(false, t0 + s(7300));
        assert_eq!(
            i.deadline(),
            Some(t0 + s(7200) + T),
            "unblocked ticks keep it"
        );
        assert!(i.expire(t0 + s(7200) + T));
    }

    #[test]
    fn wake_swallows_the_key_and_asleep_has_no_deadline() {
        let t0 = Instant::now();
        let mut i = Idle::new(Some(T), t0);
        assert!(i.expire(t0 + T));
        assert_eq!(i.deadline(), None, "asleep: nothing to wake up for");
        i.set_blocked(false, t0 + T + s(10));
        assert_eq!(i.deadline(), None);
        assert!(i.key(t0 + T + s(3600)), "the waking key is swallowed");
        assert!(!i.asleep());
        assert_eq!(i.deadline(), Some(t0 + T + s(3600) + T));
        assert!(!i.key(t0 + T + s(3601)), "the next key is a normal key");
    }

    #[test]
    fn manual_standby_and_disabled() {
        let t0 = Instant::now();
        let mut i = Idle::new(Some(T), t0);
        assert!(i.sleep(), "Turn off projector");
        assert!(!i.sleep(), "already asleep");
        assert_eq!(i.deadline(), None);
        assert!(i.key(t0 + s(1)));

        let mut off = Idle::new(Some(Duration::ZERO), t0);
        assert_eq!(off.timeout(), None, "0 disables");
        assert_eq!(off.deadline(), None);
        assert!(!off.expire(t0 + s(100_000)));
        // Manual standby still works with the timer off.
        assert!(off.sleep());
        assert!(off.key(t0 + s(2)));
        assert!(Idle::new(None, t0).deadline().is_none());
    }

    #[test]
    fn fresh_start_waits_the_full_timeout() {
        let t0 = Instant::now();
        let mut i = Idle::new(Some(T), t0);
        i.set_blocked(false, t0);
        for n in [0, 1, 5, 60, 899] {
            assert!(!i.expire(t0 + s(n)), "no standby {n} s after start");
        }
        assert!(i.expire(t0 + s(900)));
    }

    #[test]
    fn found_off_at_start() {
        let t0 = Instant::now();
        let mut i = Idle::new(Some(T), t0);
        assert!(i.already_off());
        assert!(!i.already_off());
        assert_eq!(i.deadline(), None);
        assert!(
            i.power_report(Some(true), t0 + s(30)),
            "turned on later: awake"
        );
        let mut i = Idle::new(Some(T), t0);
        i.already_off();
        assert!(i.key(t0 + s(5)), "a key wakes it (and is swallowed)");
    }

    #[test]
    fn projector_turned_on_with_its_own_remote() {
        let t0 = Instant::now();
        let mut i = Idle::new(Some(T), t0);
        assert!(!i.power_report(Some(true), t0), "awake: nothing to clear");
        i.sleep();
        assert!(
            !i.power_report(Some(true), t0 + s(1)),
            "a stale 'on' right after standby is ignored"
        );
        assert!(!i.power_report(None, t0 + s(2)));
        assert!(!i.power_report(Some(false), t0 + s(3)));
        assert!(i.asleep());
        assert!(i.power_report(Some(true), t0 + s(500)));
        assert!(!i.asleep());
        assert_eq!(i.deadline(), Some(t0 + s(500) + T), "the timer runs again");
        assert!(!i.key(t0 + s(501)), "keys are normal again");
    }
}
