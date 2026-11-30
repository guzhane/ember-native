use std::time::{Duration, Instant};

/// A value easing towards a target (cubic ease-out). Screens hold these and the event loop
/// keeps redrawing only while at least one is still `active`.
#[derive(Clone, Copy, Debug)]
pub struct Tween {
    from: f32,
    to: f32,
    start: Instant,
    dur: Duration,
}

impl Tween {
    pub fn fixed(v: f32, now: Instant) -> Self {
        Tween {
            from: v,
            to: v,
            start: now,
            dur: Duration::ZERO,
        }
    }

    /// Head for `to` from wherever the value currently is. A no-op if already heading there.
    pub fn go(&mut self, to: f32, now: Instant, ms: u64) {
        if to == self.to {
            return;
        }
        self.from = self.get(now);
        self.to = to;
        self.start = now;
        self.dur = Duration::from_millis(ms);
    }

    /// Restart from an explicit value.
    pub fn restart(&mut self, from: f32, to: f32, now: Instant, ms: u64) {
        *self = Tween {
            from,
            to,
            start: now,
            dur: Duration::from_millis(ms),
        };
    }

    pub fn get(&self, now: Instant) -> f32 {
        if self.dur.is_zero() {
            return self.to;
        }
        let t = (now.saturating_duration_since(self.start).as_secs_f32() / self.dur.as_secs_f32())
            .clamp(0.0, 1.0);
        let e = 1.0 - (1.0 - t).powi(3);
        self.from + (self.to - self.from) * e
    }

    pub fn target(&self) -> f32 {
        self.to
    }

    pub fn active(&self, now: Instant) -> bool {
        self.from != self.to && now.saturating_duration_since(self.start) < self.dur
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settles_on_target_and_goes_idle() {
        let t0 = Instant::now();
        let mut tw = Tween::fixed(0.0, t0);
        assert!(!tw.active(t0));
        tw.go(1.0, t0, 120);
        assert!(tw.active(t0 + Duration::from_millis(60)));
        let mid = tw.get(t0 + Duration::from_millis(60));
        assert!(
            mid > 0.5 && mid < 1.0,
            "ease-out is past halfway at t=0.5: {mid}"
        );
        let end = t0 + Duration::from_millis(120);
        assert_eq!(tw.get(end), 1.0);
        assert!(!tw.active(end));
    }
}
