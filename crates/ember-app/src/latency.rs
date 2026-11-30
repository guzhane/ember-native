//! Opt-in key-to-screen latency log (`EMBER_LATENCY=1`, SPEC §8.2): every key is stamped
//! when it reaches the loop's inbox (stdin/FIFO or a remote thread), again when the shell has
//! handled it, and the frame that first reflects it carries the marks to its page flip. Per
//! key on stderr:
//!
//! ```text
//! latency: key=Ok queue 0.1 handle 2.3 wait 0.0 draw 1.8 present 0.9 swap 0.4 flip 11.2 total 16.7 ms (event read +0.2) cpu 1608 MHz at=info:Button(Play)
//! latency:  frame pieces=… batches=… layer=… prefix=… cpu(plan,cull,build,draw)=…
//! ```
//!
//! - `queue`: inbox → the loop picked it up; `handle`: the shell's key handling (DB queries,
//!   layout, screen construction); `wait`: until the frame started (a flip in flight or a
//!   frame queued ahead).
//! - `draw` / `present` / `swap`: the frame's CPU parts (app drawing, incl. texture uploads
//!   and, during playback, mpv's `video` pass; renderer submit; eglSwapBuffers + commit).
//! - `flip`: commit → the vblank that scanned the frame out (GPU + waiting for vblank; the
//!   page-flip event's kernel timestamp). `total`: inbox → that vblank. `event read`: how
//!   much later the loop read the event.
//! - `gpu` (only with `EMBER_GPU_TIMING=1`, which serialises CPU and GPU): the frame's GPU
//!   time, also inside `swap` then.
//! - `cpu`: CPU 0's clock when the key arrived; `at`: where the key went (page or top layer,
//!   focus, open picker), so a script can tell it did not drift.
//! - The `frame` line: the renderer's statistics for that frame.
//! - A later `settled` line gives the time until no image was left decoding or downloading
//!   (posters popping in after the first frame).
//!
//! A FIFO line `mark TEXT` logs `latency: mark TEXT` to label the keys that follow.
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use ember_core::Key;

pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("EMBER_LATENCY").is_ok_and(|v| !v.is_empty() && v != "0"))
}

/// Receipt stamps of keys sent but not yet pumped, in send order (the inbox is FIFO), with
/// the CPU clock (MHz) at that moment.
static RECEIVED: Mutex<VecDeque<(Instant, u32)>> = Mutex::new(VecDeque::new());

/// A key went into the inbox (any thread).
pub fn received() {
    if enabled() {
        let at = Instant::now();
        let mhz = cpu_mhz();
        if let Ok(mut q) = RECEIVED.lock() {
            q.push_back((at, mhz));
        }
    }
}

/// The loop took a key out of the inbox: its receipt stamp and CPU clock.
pub fn take_received() -> Option<(Instant, u32)> {
    if !enabled() {
        return None;
    }
    RECEIVED.lock().ok().and_then(|mut q| q.pop_front())
}

/// CPU 0's current clock in MHz (0 when cpufreq can't tell). With the `ondemand`
/// governor an idle CPU sits at its lowest step and the key is handled at that clock.
fn cpu_mhz() -> u32 {
    std::fs::read_to_string("/sys/devices/system/cpu/cpufreq/policy0/scaling_cur_freq")
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .map_or(0, |khz| khz / 1000)
}

/// One key on its way to the screen.
#[derive(Clone, Debug)]
pub struct Mark {
    pub key: Key,
    pub received: Instant,
    /// CPU clock when the key arrived.
    pub mhz: u32,
    pub pumped: Instant,
    pub handled: Instant,
    /// Where the key went (page / top layer, focus, open picker).
    pub at: String,
}

/// The marks a frame carries, with the frame's own timestamps.
#[derive(Debug)]
pub struct Frame {
    pub marks: Vec<Mark>,
    pub start: Instant,
    /// Video frames: mpv's render call, part of `draw` (it paces itself to the display).
    pub video: Option<Duration>,
    pub drawn: Instant,
    pub presented: Instant,
    pub committed: Instant,
    /// `EMBER_GPU_TIMING`: the glFinish wait before the swap (the frame's GPU time; it is
    /// then also inside `swap`, and `flip` is only the wait for vblank).
    pub gpu: Option<Duration>,
    /// The renderer's own summary of the frame (pieces, batches, layer, CPU split).
    pub render: String,
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

impl Frame {
    /// The flip carrying this frame scanned out at `shown` (the event's vblank timestamp);
    /// the loop read the event at `seen`.
    pub fn report(&self, shown: Instant, seen: Instant) {
        for m in &self.marks {
            eprintln!(
                "latency: key={:?} queue {:.1} handle {:.1} wait {:.1} draw {:.1} present {:.1} swap {:.1} flip {:.1} total {:.1} ms (event read +{:.1}){}{} cpu {} MHz at={}",
                m.key,
                ms(m.pumped - m.received),
                ms(m.handled - m.pumped),
                ms(self.start.saturating_duration_since(m.handled)),
                ms(self.drawn - self.start),
                ms(self.presented - self.drawn),
                ms(self.committed - self.presented),
                ms(shown.saturating_duration_since(self.committed)),
                ms(shown.saturating_duration_since(m.received)),
                ms(seen.saturating_duration_since(shown)),
                self.gpu
                    .map(|g| format!(" gpu {:.1}", ms(g)))
                    .unwrap_or_default(),
                self.video
                    .map(|v| format!(" video {:.1}", ms(v)))
                    .unwrap_or_default(),
                m.mhz,
                m.at,
            );
        }
        eprintln!("latency:  frame{}", self.render);
    }
}

/// After a reported key: when the screen has stopped waiting for images.
pub struct Settle {
    pub received: Instant,
    pub frames: u32,
}

impl Settle {
    /// Give up on a screen that never settles (art that cannot be fetched).
    pub const LIMIT: Duration = Duration::from_secs(10);

    pub fn report(&self, now: Instant) {
        eprintln!(
            "latency: settled {:.1} ms after the key ({} more frames)",
            ms(now - self.received),
            self.frames
        );
    }
}
