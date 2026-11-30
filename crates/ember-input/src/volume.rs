//! Volume keys go to the audio system (the soundbar, CEC logical address 5) as HDMI-CEC
//! `<User Control Pressed>` + `<User Control Released>`: with AC-3/E-AC-3 passthrough the player
//! can't scale the bitstream, and on the menus there is nothing of ours to scale. This module is
//! the pure rate limit in front of the bus; `cec.rs` sends the frames.
//!
//! Every key event (press or autorepeat) is one step: Pressed and Released go out together, the
//! way libCEC does it, so a lost Released can never leave the soundbar ramping. A held key
//! repeats at evdev speed (~30/s) but a CEC frame takes ~40-60 ms on the wire, so repeats closer
//! than [`REPEAT_GAP`] are dropped, and nothing new is sent while the last pair is still being
//! transmitted (bounded by [`IN_FLIGHT_MAX`] in case a transmit result never arrives).

use std::time::{Duration, Instant};

/// A volume request from either remote.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Volume {
    Up,
    Down,
    /// Toggle mute.
    Mute,
}

impl Volume {
    /// The `<User Control Pressed>` operand.
    pub fn ui_code(self) -> u8 {
        match self {
            Volume::Up => crate::cec_proto::UI_VOLUME_UP,
            Volume::Down => crate::cec_proto::UI_VOLUME_DOWN,
            Volume::Mute => crate::cec_proto::UI_MUTE,
        }
    }
}

/// Held Up/Down: at most one step per this.
pub const REPEAT_GAP: Duration = Duration::from_millis(150);
/// Mute toggles: a bouncing or held key must not mute and unmute again.
pub const MUTE_GAP: Duration = Duration::from_millis(400);
/// Longest wait for the previous pair's transmit result before sending anyway.
pub const IN_FLIGHT_MAX: Duration = Duration::from_millis(500);

#[derive(Debug, Default)]
pub struct Gate {
    last: Option<(Volume, Instant)>,
    in_flight_since: Option<Instant>,
}

impl Gate {
    /// Whether to send `v` now; if so, it counts as in flight until [`Gate::sent`].
    pub fn allow(&mut self, v: Volume, now: Instant) -> bool {
        if self
            .in_flight_since
            .is_some_and(|t| now.saturating_duration_since(t) < IN_FLIGHT_MAX)
        {
            return false;
        }
        if let Some((lv, lt)) = self.last {
            let gap = if v == Volume::Mute {
                MUTE_GAP
            } else {
                REPEAT_GAP
            };
            if lv == v && now.saturating_duration_since(lt) < gap {
                return false;
            }
        }
        self.last = Some((v, now));
        self.in_flight_since = Some(now);
        true
    }

    /// The pair's last frame (`<User Control Released>`) was transmitted, or failed.
    pub fn sent(&mut self) {
        self.in_flight_since = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn held_key_is_rate_limited() {
        let t0 = Instant::now();
        let mut g = Gate::default();
        assert!(g.allow(Volume::Up, t0));
        g.sent();
        // evdev autorepeat every 33 ms: only every ~150 ms gets through.
        let sent = (1..=30)
            .filter(|i| {
                let ok = g.allow(Volume::Up, t0 + ms(33 * i));
                if ok {
                    g.sent();
                }
                ok
            })
            .count();
        assert!((5..=7).contains(&sent), "{sent}");
    }

    #[test]
    fn nothing_while_in_flight_but_not_forever() {
        let t0 = Instant::now();
        let mut g = Gate::default();
        assert!(g.allow(Volume::Up, t0));
        assert!(
            !g.allow(Volume::Down, t0 + ms(20)),
            "previous pair on the wire"
        );
        assert!(g.allow(Volume::Down, t0 + IN_FLIGHT_MAX), "lost tx result");
        g.sent();
        assert!(
            g.allow(Volume::Up, t0 + IN_FLIGHT_MAX + ms(1)),
            "other key: no gap"
        );
    }

    #[test]
    fn mute_does_not_bounce() {
        let t0 = Instant::now();
        let mut g = Gate::default();
        assert!(g.allow(Volume::Mute, t0));
        g.sent();
        assert!(!g.allow(Volume::Mute, t0 + ms(200)));
        assert!(g.allow(Volume::Mute, t0 + MUTE_GAP));
    }

    #[test]
    fn codes() {
        assert_eq!(Volume::Up.ui_code(), 0x41);
        assert_eq!(Volume::Down.ui_code(), 0x42);
        assert_eq!(Volume::Mute.ui_code(), 0x43);
    }
}
