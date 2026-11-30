//! Restart-on-EOF policy for Live TV. FFmpeg's reconnect options (see
//! [`crate::options::live_options`]) absorb short drops; when a stream still ends (server closed
//! the MPEG-TS connection, HLS playlist went stale) the player reloads it with backoff.
//!
//! Pure state machine with no sleeping: the player exposes the next reload deadline so the app's
//! event loop can wait on it (winit `WaitUntil`, epoll timeout).

use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct RestartPolicy {
    /// Consecutive failed restarts before giving up.
    pub max_attempts: u32,
    /// Delay before the second attempt; doubles each attempt. The first attempt is immediate.
    pub base_delay: Duration,
    pub max_delay: Duration,
    /// Playback this long counts as recovered and resets the attempt counter.
    pub stable_after: Duration,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        RestartPolicy {
            max_attempts: 8,
            base_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(10),
            stable_after: Duration::from_secs(30),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Restart { attempt: u32, delay: Duration },
    GiveUp,
}

#[derive(Debug, Default)]
pub(crate) struct LiveState {
    attempts: u32,
    playing_since: Option<Instant>,
}

impl LiveState {
    /// The stream is (re)playing: first frame after a load.
    pub fn on_playing(&mut self, now: Instant) {
        self.playing_since.get_or_insert(now);
    }

    pub fn reset(&mut self) {
        *self = LiveState::default();
    }

    /// The live stream ended by EOF or error.
    pub fn on_end(&mut self, policy: &RestartPolicy, now: Instant) -> Decision {
        if let Some(since) = self.playing_since.take() {
            if now.duration_since(since) >= policy.stable_after {
                self.attempts = 0;
            }
        }
        self.attempts += 1;
        if self.attempts > policy.max_attempts {
            return Decision::GiveUp;
        }
        let delay = match self.attempts {
            1 => Duration::ZERO,
            n => policy
                .base_delay
                .saturating_mul(1 << (n - 2).min(16))
                .min(policy.max_delay),
        };
        Decision::Restart {
            attempt: self.attempts,
            delay,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_and_give_up() {
        let p = RestartPolicy {
            max_attempts: 4,
            ..Default::default()
        };
        let mut s = LiveState::default();
        let t = Instant::now();
        let delays: Vec<_> = (0..4)
            .map(|_| match s.on_end(&p, t) {
                Decision::Restart { delay, .. } => delay.as_secs(),
                Decision::GiveUp => 99,
            })
            .collect();
        assert_eq!(delays, vec![0, 1, 2, 4]);
        assert_eq!(s.on_end(&p, t), Decision::GiveUp);
    }

    #[test]
    fn stable_playback_resets() {
        let p = RestartPolicy::default();
        let mut s = LiveState::default();
        let t = Instant::now();
        s.on_end(&p, t);
        s.on_end(&p, t);
        s.on_playing(t);
        let later = t + Duration::from_secs(60);
        assert_eq!(
            s.on_end(&p, later),
            Decision::Restart {
                attempt: 1,
                delay: Duration::ZERO
            }
        );
    }
}
