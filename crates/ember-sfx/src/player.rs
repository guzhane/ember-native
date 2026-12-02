//! The sound thread's logic, independent of the audio backend so it can be tested with a fake
//! device: open on demand, write mixed periods without ever blocking, close when idle, stalled
//! or muted, and publish "released" once the device is really closed.

use crate::mixer::Mixer;
use crate::{Cmd, Config, Shared, CHANNELS};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// After a failed open, drop sounds without retrying for this long (libasound logs every
/// failed open itself, and a missing device won't appear between two key presses).
pub(crate) const RETRY_AFTER: Duration = Duration::from_secs(2);
/// Longest sleep on the device between two looks at the command channel. Bounds how long a
/// mute waits for the thread when the device has no room (normally it frees a period every
/// ~5 ms).
pub(crate) const WAIT_MS: u32 = 10;
/// No frame accepted for this long means the sink has stopped consuming (HDMI unplugged, clock
/// gone): close the device instead of holding it.
pub(crate) const STALL: Duration = Duration::from_millis(750);
/// 18 kHz sine at -54 dBFS (amp = 64) for 48 kHz PCM (exact 8-frame period, 3 cycles / 8 frames).
/// Inaudible to humans, but non-zero so HDMI soundbars with digital auto-mute gates (Grundig
/// DSB5000) unlock and stay awake instead of swallowing short 80 ms UI ticks.
const KEEPALIVE_TABLE: [i16; 8] = [0, 45, -64, 45, 0, -45, 64, -45];

/// What a write can report besides progress.
#[derive(Debug)]
pub(crate) enum SinkError {
    /// No room right now (non-blocking device).
    WouldBlock,
    /// The device is unusable; close it.
    Fatal(String),
}

/// An open, non-blocking output device. Dropping it must close the device.
pub(crate) trait Sink {
    /// Frames per period.
    fn period(&self) -> usize;
    /// Write interleaved stereo samples without blocking; returns the frames accepted.
    fn write(&mut self, buf: &[i16]) -> Result<usize, SinkError>;
    /// Sleep until there is room or `ms` passes.
    fn wait(&mut self, ms: u32);
}

pub(crate) type Opener = Box<dyn FnMut(&str) -> Result<Box<dyn Sink>, String> + Send>;

pub(crate) struct Player {
    config: Config,
    bank: Vec<Option<Arc<[i16]>>>,
    shared: Arc<Shared>,
    opener: Opener,
    out: Option<Box<dyn Sink>>,
    mixer: Mixer,
    /// The period being written and how much of it the device took.
    pending: Vec<i16>,
    pending_off: usize,
    last_sound: Instant,
    last_progress: Instant,
    last_error: String,
    retry_at: Option<Instant>,
    /// Frames of silence still to write before any sound, after a fresh open
    /// ([`Config::preroll`]).
    preroll_left: usize,
    /// Frame phase into [`KEEPALIVE_TABLE`].
    keepalive_phase: usize,
    /// The last mute state acted on, so each transition is logged once.
    muted_seen: bool,
    /// A stall was logged and the device has not made progress since.
    stall_logged: bool,
}

impl Player {
    pub fn new(
        config: Config,
        bank: Vec<Option<Arc<[i16]>>>,
        shared: Arc<Shared>,
        opener: Opener,
    ) -> Player {
        let now = Instant::now();
        Player {
            config,
            bank,
            shared,
            opener,
            out: None,
            mixer: Mixer::default(),
            pending: Vec::new(),
            pending_off: 0,
            last_sound: now,
            last_progress: now,
            last_error: String::new(),
            retry_at: None,
            preroll_left: 0,
            keepalive_phase: 0,
            muted_seen: false,
            stall_logged: false,
        }
    }

    pub fn run(mut self, rx: Receiver<Cmd>) {
        loop {
            // Sleep in recv while the device is closed: zero wakeups when the UI is quiet.
            if self.out.is_none() {
                match rx.recv() {
                    Ok(cmd) => self.handle(cmd),
                    Err(_) => return,
                }
            }
            loop {
                match rx.try_recv() {
                    Ok(cmd) => self.handle(cmd),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            self.sync_mute();
            self.tick(Instant::now());
        }
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Play(sound) => {
                let Some(samples) = self.bank[sound as usize].clone() else {
                    return;
                };
                if !self.ensure_open() {
                    return;
                }
                self.mixer.add(samples);
                self.last_sound = Instant::now();
            }
            // The muted flag itself lives in `shared`; `sync_mute` acts on it.
            Cmd::Mute => {}
            Cmd::Unmute => {
                // Unmuting usually follows the player closing the device: try it right away.
                self.retry_at = None;
                if self.muted_seen && !self.shared.lock().muted {
                    self.muted_seen = false;
                    eprintln!("ember-sfx: {}: unmuted", self.config.device);
                    // On sinks that need a silence pre-roll (HDMI soundbars switching back from
                    // compressed bitstream to PCM), open immediately so the silence runs while
                    // the user returns to the UI, instead of delaying or crackling on the first tap.
                    if !self.config.preroll.is_zero() {
                        self.ensure_open();
                    }
                }
            }
        }
    }

    /// If muted: close the device and publish that it is released.
    fn sync_mute(&mut self) {
        let seq = {
            let st = self.shared.lock();
            if !st.muted {
                return;
            }
            st.mute_seq
        };
        if !self.muted_seen {
            self.muted_seen = true;
            eprintln!(
                "ember-sfx: {}: muted{}",
                self.config.device,
                if self.out.is_some() {
                    " (closing the device)"
                } else {
                    ""
                }
            );
        }
        self.close();
        self.mixer.clear();
        self.shared.released(seq);
    }

    fn close(&mut self) {
        self.out = None;
        self.preroll_left = 0;
        self.pending.clear();
        self.pending_off = 0;
    }

    fn ensure_open(&mut self) -> bool {
        if self.out.is_some() {
            return true;
        }
        if self.retry_at.is_some_and(|t| Instant::now() < t) {
            return false;
        }
        // Checked under the lock, and `opening` is set under it too, so a mute that lands
        // while the device opens is seen right after (below) and never published early.
        if !self.shared.begin_open() {
            return false;
        }
        let res = (self.opener)(&self.config.device);
        let muted_meanwhile = self.shared.end_open();
        match res {
            Ok(o) if !muted_meanwhile => {
                if !self.last_error.is_empty() {
                    eprintln!("ember-sfx: {}: open again", self.config.device);
                }
                // The sink locks onto the new stream during this silence, not during the tap.
                self.preroll_left =
                    (self.config.preroll.as_secs_f64() * crate::RATE as f64) as usize;
                self.last_error.clear();
                self.retry_at = None;
                self.out = Some(o);
                let now = Instant::now();
                self.last_progress = now;
                self.last_sound = now;
                true
            }
            Ok(_) => false, // dropped (closed) here; sync_mute publishes the release
            Err(msg) => {
                // Busy (the player has it) or missing: drop the sound, and say so once rather
                // than on every keypress.
                if msg != self.last_error {
                    eprintln!("ember-sfx: {}: {msg}", self.config.device);
                    self.last_error = msg;
                }
                self.retry_at = Some(Instant::now() + RETRY_AFTER);
                false
            }
        }
    }

    /// Feed the device without blocking for more than [`WAIT_MS`].
    fn tick(&mut self, now: Instant) {
        let Some(out) = self.out.as_mut() else { return };
        if self.pending_off >= self.pending.len() {
            if self.mixer.is_idle() && now.duration_since(self.last_sound) >= self.config.idle_close
            {
                self.close();
                return;
            }
            self.pending.resize(out.period() * CHANNELS, 0);
            if self.preroll_left > 0 {
                // Pre-roll: silence (or keepalive); queued sounds wait in the mixer.
                self.pending.fill(0);
                self.preroll_left = self.preroll_left.saturating_sub(out.period());
            } else {
                self.mixer.fill(&mut self.pending, self.config.gain);
            }
            if self.config.keepalive {
                for frame in self.pending.chunks_exact_mut(CHANNELS) {
                    let k = KEEPALIVE_TABLE[self.keepalive_phase & 7];
                    self.keepalive_phase = self.keepalive_phase.wrapping_add(1);
                    for s in frame {
                        *s = s.saturating_add(k);
                    }
                }
            }
            self.pending_off = 0;
        }
        match out.write(&self.pending[self.pending_off..]) {
            Ok(frames) if frames > 0 => {
                self.pending_off = (self.pending_off + frames * CHANNELS).min(self.pending.len());
                self.last_progress = now;
                if self.stall_logged {
                    self.stall_logged = false;
                    eprintln!("ember-sfx: {}: device consuming again", self.config.device);
                }
            }
            Ok(_) | Err(SinkError::WouldBlock) => {
                if now.duration_since(self.last_progress) >= STALL {
                    if !self.stall_logged {
                        self.stall_logged = true;
                        self.last_error = "stalled".into();
                        eprintln!(
                            "ember-sfx: {}: device stopped consuming for {STALL:?}; closing it",
                            self.config.device
                        );
                    }
                    self.fail();
                } else {
                    out.wait(WAIT_MS);
                }
            }
            Err(SinkError::Fatal(e)) => {
                if e != self.last_error {
                    eprintln!("ember-sfx: {}: {e}", self.config.device);
                    self.last_error = e;
                }
                self.fail();
            }
        }
    }

    fn fail(&mut self) {
        self.close();
        self.mixer.clear();
        self.retry_at = Some(Instant::now() + RETRY_AFTER);
    }
}

#[cfg(test)]
mod tests {
    use crate::{Config, Sfx, Sound};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use super::{Sink, SinkError};

    /// Fake device: counts opens/closes, can refuse frames forever (a stalled HDMI sink).
    #[derive(Default)]
    struct Probe {
        opens: AtomicUsize,
        open_now: AtomicUsize,
        stalled: AtomicBool,
        written: AtomicUsize,
        /// 1 + frame index of the first non-silent sample written (0 until then).
        first_sound: AtomicUsize,
        /// Set while the device is open; checked by the "never open while muted" test.
        log: Mutex<Vec<&'static str>>,
    }

    struct Fake(Arc<Probe>);

    impl Sink for Fake {
        fn period(&self) -> usize {
            256
        }
        fn write(&mut self, buf: &[i16]) -> Result<usize, SinkError> {
            if self.0.stalled.load(Ordering::SeqCst) {
                return Err(SinkError::WouldBlock);
            }
            let before = self.0.written.fetch_add(buf.len() / 2, Ordering::SeqCst);
            if let Some(i) = buf.iter().position(|&x| x != 0) {
                let _ = self.0.first_sound.compare_exchange(
                    0,
                    before + i / 2 + 1,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                );
            }
            Ok(buf.len() / 2)
        }
        fn wait(&mut self, ms: u32) {
            std::thread::sleep(Duration::from_millis(ms as u64));
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.0.open_now.fetch_sub(1, Ordering::SeqCst);
            self.0.log.lock().unwrap().push("close");
        }
    }

    fn sfx(probe: &Arc<Probe>, idle_close: Duration) -> Sfx {
        let p = probe.clone();
        let cfg = Config {
            device: "fake".into(),
            idle_close,
            ..Config::default()
        };
        Sfx::with_opener(
            cfg,
            Box::new(move |_| {
                p.opens.fetch_add(1, Ordering::SeqCst);
                p.open_now.fetch_add(1, Ordering::SeqCst);
                p.log.lock().unwrap().push("open");
                Ok(Box::new(Fake(p.clone())) as Box<dyn Sink>)
            }),
        )
        .unwrap()
    }

    fn eventually(what: &str, f: impl Fn() -> bool) {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(3), "timed out: {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn mute_releases_quickly_even_when_the_sink_is_stalled() {
        let probe = Arc::new(Probe::default());
        let s = sfx(&probe, Duration::from_secs(30));
        s.play(Sound::Notify);
        eventually("open", || probe.open_now.load(Ordering::SeqCst) == 1);
        probe.stalled.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(30));
        let t = Instant::now();
        let released = s.mute();
        assert!(released.wait(crate::RELEASE_WAIT), "not released");
        assert!(
            t.elapsed() < Duration::from_millis(100),
            "{:?}",
            t.elapsed()
        );
        assert_eq!(probe.open_now.load(Ordering::SeqCst), 0);
        assert!(released.is_released());
    }

    #[test]
    fn set_muted_is_bounded_and_reports_release() {
        let probe = Arc::new(Probe::default());
        let s = sfx(&probe, Duration::from_secs(30));
        s.play(Sound::Click);
        eventually("open", || probe.open_now.load(Ordering::SeqCst) == 1);
        assert!(s.set_muted(true));
        assert_eq!(probe.open_now.load(Ordering::SeqCst), 0);
        // Muted: sounds are dropped and the device stays closed.
        s.play(Sound::Click);
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(probe.opens.load(Ordering::SeqCst), 1);
        assert!(s.set_muted(false));
        s.play(Sound::Click);
        eventually("reopen", || probe.opens.load(Ordering::SeqCst) == 2);
    }

    #[test]
    fn plays_queued_before_a_mute_never_open_after_release() {
        // A burst of plays followed by a mute: once the mute reports released, the device must
        // stay closed (a queued Play must not reopen it behind the player's back).
        for _ in 0..50 {
            let probe = Arc::new(Probe::default());
            let s = sfx(&probe, Duration::from_secs(30));
            for _ in 0..4 {
                s.play(Sound::Cursor);
            }
            let r = s.mute();
            assert!(r.wait(crate::RELEASE_WAIT));
            assert_eq!(probe.open_now.load(Ordering::SeqCst), 0);
            std::thread::sleep(Duration::from_millis(5));
            assert_eq!(probe.open_now.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn stale_release_does_not_satisfy_a_newer_mute() {
        let probe = Arc::new(Probe::default());
        let s = sfx(&probe, Duration::from_secs(30));
        let first = s.mute();
        assert!(first.wait(crate::RELEASE_WAIT));
        s.unmute();
        let second = s.mute();
        assert!(second.seq > first.seq);
        assert!(second.wait(crate::RELEASE_WAIT));
    }

    #[test]
    fn stalled_sink_is_closed_on_its_own() {
        let probe = Arc::new(Probe::default());
        let s = sfx(&probe, Duration::from_secs(30));
        probe.stalled.store(true, Ordering::SeqCst);
        s.play(Sound::Click);
        eventually("open", || probe.opens.load(Ordering::SeqCst) == 1);
        let t = Instant::now();
        eventually("stall close", || probe.open_now.load(Ordering::SeqCst) == 0);
        assert!(t.elapsed() >= super::STALL - Duration::from_millis(50));
    }

    #[test]
    fn idle_close_by_wall_clock() {
        let probe = Arc::new(Probe::default());
        let s = sfx(&probe, Duration::from_millis(100));
        s.play(Sound::Cursor);
        eventually("open", || probe.opens.load(Ordering::SeqCst) == 1);
        eventually("idle close", || probe.open_now.load(Ordering::SeqCst) == 0);
        assert!(probe.written.load(Ordering::SeqCst) > 0);
        drop(s);
        let log = probe.log.lock().unwrap();
        assert_eq!(&log[..], &["open", "close"]);
    }

    #[test]
    fn preroll_silence_comes_before_the_first_sound_and_the_window_closes() {
        let probe = Arc::new(Probe::default());
        let p = probe.clone();
        let cfg = Config {
            device: "fake".into(),
            idle_close: Duration::from_millis(100),
            preroll: Duration::from_millis(100), // 4800 frames
            ..Config::default()
        };
        let s = Sfx::with_opener(
            cfg,
            Box::new(move |_| {
                p.opens.fetch_add(1, Ordering::SeqCst);
                p.open_now.fetch_add(1, Ordering::SeqCst);
                p.log.lock().unwrap().push("open");
                Ok(Box::new(Fake(p.clone())) as Box<dyn Sink>)
            }),
        )
        .unwrap();
        // Unmuted but silent: nothing is opened (zero wakeups at idle).
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(probe.opens.load(Ordering::SeqCst), 0);
        s.play(Sound::Click);
        eventually("first sound written", || {
            probe.first_sound.load(Ordering::SeqCst) != 0
        });
        assert!(probe.first_sound.load(Ordering::SeqCst) > 4800);
        eventually("window closes", || {
            probe.open_now.load(Ordering::SeqCst) == 0
        });
        // A sound inside the window reuses the stream: no second pre-roll needed then, and
        // after the window it reopens with one.
        assert_eq!(probe.opens.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn release_wait_after_drop_does_not_hang() {
        let probe = Arc::new(Probe::default());
        let s = sfx(&probe, Duration::from_secs(30));
        let r = s.mute();
        drop(s);
        assert!(r.wait(Duration::from_millis(50)));
    }
}
