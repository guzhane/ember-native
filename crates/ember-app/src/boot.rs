//! The loading state: ember-splash's logo and dots (same pixels, same place, same phase:
//! `ember_core::boot`), drawn over Home until Home has its data and its art, then faded out.
//! On the Pi the first frames continue the splash's animation without a visible seam.

use std::cell::Cell;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use ember_core::boot;
use ember_core::{Color, Rect};
use ember_render::{ImageReq, Renderer, CANVAS_H, CANVAS_W};

/// Longest the loading state stays up after the first frame, ready or not.
const CAP: Duration = Duration::from_secs(2);
const FADE: Duration = Duration::from_millis(300);

pub fn logo_req() -> ImageReq {
    ImageReq::embedded(
        "ember_logo_224",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/icons/ember_logo_224.png"
        )),
        boot::LOGO,
        boot::LOGO,
    )
}

/// Seconds of CLOCK_MONOTONIC (since the kernel started) at `at`. `Instant` is
/// CLOCK_MONOTONIC on Linux; pair it with the raw clock once.
pub fn mono_secs(at: Instant) -> f64 {
    static BASE: OnceLock<(Instant, f64)> = OnceLock::new();
    let (i0, s0) = *BASE.get_or_init(|| {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        (Instant::now(), ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9)
    });
    s0 + at.saturating_duration_since(i0).as_secs_f64() - i0.saturating_duration_since(at).as_secs_f64()
}

/// Log the first frame on screen once (the precise "something of ember is up" number;
/// journald's receive times are wrong this early in the boot).
pub fn first_frame() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        eprintln!(
            "ember: first frame at {:.3} s since boot",
            mono_secs(Instant::now())
        )
    });
}

/// Decode the logo before the first frame, so frame one already shows it (the image cache
/// decodes on worker threads). `wait(ms)` sleeps until the renderer's waker fires or `ms`
/// pass.
pub fn preload(r: &mut Renderer, mut wait: impl FnMut(i32)) {
    let t = Instant::now();
    r.prefetch(&logo_req());
    while r.images_pending() > 0 && t.elapsed() < Duration::from_millis(500) {
        wait(20);
        r.poll();
    }
}

pub struct Loading {
    /// `--loading` with `--shot`: stay up, for screenshots of this state.
    hold: bool,
    first: Cell<Option<Instant>>,
    fade: Cell<Option<Instant>>,
    done: Cell<bool>,
}

impl Loading {
    pub fn new(hold: bool) -> Self {
        Loading {
            hold,
            first: Cell::new(None),
            fade: Cell::new(None),
            done: Cell::new(false),
        }
    }

    pub fn done(&self) -> bool {
        self.done.get()
    }

    /// A key during loading: go to Home now.
    pub fn skip(&self, now: Instant) {
        if !self.hold && self.fade.get().is_none() && !self.done.get() {
            self.fade.set(Some(now));
        }
    }

    /// Draw the overlay over whatever was drawn this frame. `ready`: Home has its data and
    /// every image it asked for.
    pub fn draw(&self, r: &mut Renderer, now: Instant, ready: bool, why: impl Fn() -> String) {
        if self.done.get() {
            return;
        }
        let first = self.first.get().unwrap_or(now);
        self.first.set(Some(first));
        if std::env::var_os("EMBER_IMG_TIMING").is_some() {
            eprintln!("ember: loading frame at {:.3}: ready={ready} ({})", mono_secs(now), why());
        }
        if self.fade.get().is_none() && !self.hold && (ready || now.saturating_duration_since(first) >= CAP) {
            self.fade.set(Some(now));
            eprintln!(
                "ember: home ready at {:.3} s since boot ({} after the first frame{})",
                mono_secs(now),
                fmt_ms(now.saturating_duration_since(first)),
                if ready { String::new() } else { format!(", capped: {}", why()) }
            );
        }
        let a = match self.fade.get() {
            Some(f) => 1.0 - (now.saturating_duration_since(f).as_secs_f32() / FADE.as_secs_f32()).min(1.0),
            None => 1.0,
        };
        if a <= 0.0 {
            self.done.set(true);
            eprintln!("ember: home shown at {:.3} s since boot", mono_secs(now));
            return;
        }
        // Ease out: quick at first, settling into Home.
        let a = a * a;
        let t = mono_secs(now);
        r.set_opacity(a);
        r.fill(Rect::new(0.0, 0.0, CANVAS_W, CANVAS_H), 0.0, boot::BG);
        r.image(&logo_req(), boot::logo_rect(), 0.0, Color::WHITE);
        for i in 0..boot::DOTS {
            r.fill(
                boot::dot_rect(i),
                boot::DOT_D / 2.0,
                boot::DOT.fade(boot::dot_alpha(i, t)),
            );
        }
        r.set_opacity(1.0);
    }
}

fn fmt_ms(d: Duration) -> String {
    format!("{} ms", d.as_millis())
}
