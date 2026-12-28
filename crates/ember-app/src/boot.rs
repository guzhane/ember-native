//! The loading state: ember-splash's logo and dots (same pixels, same place, same phase:
//! `ember_core::boot`), drawn over Home until Home has its data and its art, then faded out.
//! On the Pi the first frames continue the splash's animation without a visible seam.

use std::cell::Cell;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use ember_core::boot;
use ember_core::{Color, Rect};
use ember_render::{ImageReq, Renderer, CANVAS_H, CANVAS_W};

/// Minimum time the entry reveal stays up (skippable on any key), matching `intro.wav`.
const MIN_REVEAL: Duration = Duration::from_millis(2150);
/// Longest the loading state stays up after the first frame, ready or not.
const CAP: Duration = Duration::from_millis(3200);
const FADE: Duration = Duration::from_millis(350);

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
        let elapsed = now.saturating_duration_since(first);
        if self.fade.get().is_none()
            && !self.hold
            && ((ready && elapsed >= MIN_REVEAL) || elapsed >= CAP)
        {
            self.fade.set(Some(now));
            eprintln!(
                "ember: home ready at {:.3} s since boot ({} after the first frame{})",
                mono_secs(now),
                fmt_ms(elapsed),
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
        let et = elapsed.as_secs_f32();
        let cx = boot::LOGO_X as f32 + boot::LOGO as f32 * 0.5;
        let cy = boot::LOGO_Y as f32 + boot::LOGO as f32 * 0.5;

        r.set_opacity(a);
        r.fill(Rect::new(0.0, 0.0, CANVAS_W, CANVAS_H), 0.0, boot::BG);

        // Warm hearth glow pulsing subtly with the 0.46 s Ta-Dum thump.
        let thump = if et >= 0.46 { (-(et - 0.46) * 7.5).exp() } else { 0.0 };
        let glow_in = ((et - 0.08) / 0.40).clamp(0.0, 1.0);
        let glow_settle = 1.0 - 0.40 * ((et - 1.55) / 0.50).clamp(0.0, 1.0);
        let glow_a = (glow_in * glow_settle + thump * 0.22).clamp(0.0, 1.0);
        let glow_rings: [(f32, f32); 3] = [
            (280.0 * (1.0 + thump * 0.16), 0.07 * glow_a),
            (195.0 * (1.0 + thump * 0.12), 0.13 * glow_a),
            (125.0 * (1.0 + thump * 0.08), 0.20 * glow_a),
        ];
        for (rad, alpha) in glow_rings {
            r.fill(
                Rect::new(cx - rad, cy - rad, rad * 2.0, rad * 2.0),
                rad,
                boot::DOT.fade(alpha),
            );
        }

        // Rising ember sparks drifting upward and fading smoothly.
        let spark_fade = 1.0 - 0.65 * ((et - 1.65) / 0.45).clamp(0.0, 1.0);
        for i in 0..24u32 {
            let fi = i as f32;
            let r1 = ((fi * 78.233).sin() * 43758.5453).fract().abs();
            let r2 = ((fi * 19.19).sin() * 12345.67).fract().abs();
            let r3 = ((fi * 41.7).sin() * 9876.5).fract().abs();
            let delay = 0.10 + r2 * 0.85;
            let life = 0.72 + r1 * 0.80;
            let st = et - delay;
            if st > 0.0 && st < life {
                let p = st / life;
                let sx = cx + (r1 - 0.5) * 180.0 + (r1 - 0.5) * 90.0 * p
                    + (st * (3.5 + r2 * 5.0)).sin() * (10.0 + r1 * 18.0) * p;
                let sy = cy + 56.0 + r2 * 45.0 - (120.0 + r3 * 210.0) * p;
                let sr = (2.2 + r3 * 3.4) * (1.0 - p * 0.5);
                let sa = (p * std::f32::consts::PI).sin() * spark_fade;
                let col = if r3 > 0.65 { Color::WHITE } else { boot::DOT };
                r.fill(Rect::new(sx - sr, sy - sr, sr * 2.0, sr * 2.0), sr, col.fade(sa * 0.9));
            }
        }

        // Smooth logo scale-in (0.88 -> 1.00, zero overshoot).
        let lp = ((et - 0.20) / 0.55).clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - lp).powi(3);
        let scale = if self.hold { 1.0 } else { 0.88 + 0.12 * ease };
        let l_size = boot::LOGO as f32 * scale;
        let l_alpha = if self.hold { 1.0 } else { ((et - 0.12) / 0.35).clamp(0.0, 1.0) };
        r.image(
            &logo_req(),
            Rect::new(cx - l_size * 0.5, cy - l_size * 0.5, l_size, l_size),
            0.0,
            Color::WHITE.fade(l_alpha),
        );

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
