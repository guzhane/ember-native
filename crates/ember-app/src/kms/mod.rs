//! Pi backend: DRM/KMS + GBM + EGL + GLES2 straight on the console, no X11/Wayland.
//!
//! One thread, one `poll()`: the DRM fd (page-flip completions), an eventfd (decoded
//! images and keys from other threads), a signalfd (SIGINT/SIGTERM) and the kernel uevent
//! socket (HDMI hotplug), with the timeout set to the UI's next deadline (spotlight step,
//! clock minute, idle standby). A frame is drawn only when something changed, an idle Home
//! screen renders nothing between those deadlines, and nothing at all is drawn while the
//! display is in standby.
//!
//! At most one flip is in flight, but the UI is pipelined: while flip N waits for its vblank
//! (and the GPU is still rendering it), frame N+1 is drawn and submitted, then committed
//! the moment N's flip completes. The frame period is max(CPU, GPU) instead of CPU + GPU.
//! Video stays serial: mpv's render call paces itself to the display and needs
//! `report_swap` right after each flip. `EMBER_KMS=serial` turns the pipeline off.

mod gpu;
mod output;
mod wake;

use std::os::fd::{AsFd, AsRawFd};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use drm::control::{framebuffer, Device as _, Event};
use ember_render::{glow::HasContext, Renderer};

use crate::gl::{Glue, ProcFn};
use crate::latency;
use crate::shell::{Exit, Inbox, Shell};
use crate::Args;
use gpu::{Bo, Gpu};
use output::{Card, Output};
use wake::{EventFd, Signals, Uevents};

pub fn run(args: Args) -> Result<Exit, String> {
    // Before any thread exists (decoders, stdin, sync, remotes, mpv), so only the loop ever
    // sees these.
    let signals = Signals::block().map_err(|e| format!("signalfd: {e}"))?;
    let wake = Arc::new(EventFd::new().map_err(|e| format!("eventfd: {e}"))?);
    let waker: ember_render::Waker = {
        let wake = wake.clone();
        Arc::new(move || wake.signal())
    };
    tune_malloc();
    let mut shell = Shell::new(args.shell_options(true), Instant::now());
    // ember-splash may still hold DRM master (waiting for the EDID); our open must come after
    // its release to become master. The work above overlaps that wait.
    if args.shot.is_none() {
        output::wait_for_splash();
    }
    let card = Card::open_waiting(args.drm_card.as_deref())?;
    let (inbox, rx) = Inbox::new(waker.clone());

    if let Some(path) = args.shot.clone() {
        shell.start(inbox, rx, None);
        return shot(card, &args, &mut shell, waker, &wake, &path).map(|()| Exit::Quit);
    }

    let mut out = Output::probe(&card, args.drm_plane)?;
    let (w, h) = out.size();
    eprintln!("ember: mode {w}x{h}@{}", out.mode.vrefresh());
    let gpu = Gpu::new(card, w, h)?;
    let mut renderer = new_renderer(&gpu, waker)?;
    // The first frame continues ember-splash's logo: have it decoded before drawing.
    crate::boot::preload(&mut renderer, |ms| {
        let _ = wake::wait(&[wake.as_fd()], ms);
        wake.drain();
    });
    let proc = egl_proc();
    if proc.is_none() {
        eprintln!("ember: no eglGetProcAddress: video playback disabled");
    }
    let glue = proc.as_ref().map(Glue::new);

    crate::cmd::spawn_stdin(inbox.clone());
    shell.set_drm_display(ember_player::DrmDisplay {
        fd: gpu.gbm.as_fd().as_raw_fd(),
        crtc_id: out.crtc_id() as i32,
        connector_id: out.connector_id() as i32,
        render_fd: -1,
        draw_width: w as i32,
        draw_height: h as i32,
    });
    shell.start(inbox, rx, proc);
    let uevents = Uevents::open()
        .map_err(|e| eprintln!("ember: no hotplug events: {e}"))
        .ok();

    let mut lp = Loop {
        args,
        shell,
        gpu,
        renderer,
        glue,
        on_screen: None,
        pending: None,
        queued: None,
        pipeline: std::env::var("EMBER_KMS").map_or(true, |v| !v.split(',').any(|k| k == "serial")),
        last_flip: None,
        hold: None,
        half_rate: std::env::var("EMBER_KMS")
            .map_or(true, |v| !v.split(',').any(|k| k == "fullrate")),
        hist: Hist::default(),
        hist_all: Hist::default(),
        hist_half: Hist::default(),
        modeset_needed: true,
        had_video: false,
        dirty: true,
        shot_path: None,
        next_stats: Instant::now(),
        timing: Timing::default(),
        gpu_timing: std::env::var_os("EMBER_GPU_TIMING").is_some(),
        cpu_mark: cpu_ticks(),
        main_mark: Duration::ZERO,
        lat_pending: None,
        lat_queued: None,
        settle: None,
    };
    eprintln!(
        "ember: frame pipeline {}",
        if lp.pipeline {
            "on"
        } else {
            "off (EMBER_KMS=serial)"
        }
    );
    let r = lp.run(&mut out, &signals, &wake, uevents.as_ref());
    if lp.args.stats {
        eprintln!("stats: hist total {}", lp.hist_all);
        eprintln!("stats: hist half-rate {}", lp.hist_half);
    }
    // mpv's render context and the sync thread go while GL and the loop still exist.
    lp.shell.shutdown();
    r
}

/// `eglGetProcAddress` from the libEGL glutin already loaded: a `'static` lookup for mpv's
/// render context (Mesa resolves core GL entry points through it too).
fn egl_proc() -> Option<ProcFn> {
    type GetProc = unsafe extern "C" fn(*const std::ffi::c_char) -> *const std::ffi::c_void;
    unsafe {
        let mut lib = libc::dlopen(c"libEGL.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_NOLOAD);
        if lib.is_null() {
            lib = libc::dlopen(c"libEGL.so.1".as_ptr(), libc::RTLD_NOW);
        }
        if lib.is_null() {
            return None;
        }
        let f = libc::dlsym(lib, c"eglGetProcAddress".as_ptr());
        if f.is_null() {
            return None;
        }
        let get: GetProc = std::mem::transmute(f);
        Some(Rc::new(move |name: &std::ffi::CStr| get(name.as_ptr())))
    }
}

fn new_renderer(gpu: &Gpu, waker: ember_render::Waker) -> Result<Renderer, String> {
    let gl = gpu.glow();
    let (renderer, version) = unsafe {
        (
            gl.get_parameter_string(ember_render::glow::RENDERER),
            gl.get_parameter_string(ember_render::glow::VERSION),
        )
    };
    // A silent fallback to llvmpipe would still render, at many times the CPU cost.
    eprintln!(
        "ember: GL {renderer} / {version}, surface {:?}",
        gpu.format()
    );
    Renderer::new(gl, waker)
}

/// `--drm --shot`: render offscreen through GBM/EGL without touching the display, so it
/// works headless and while something else holds the screen.
fn shot(
    card: Card,
    args: &Args,
    shell: &mut Shell,
    waker: ember_render::Waker,
    wake: &EventFd,
    path: &Path,
) -> Result<(), String> {
    let (sw, sh) = args.shot_size;
    let gpu = Gpu::new(card, sw, sh)?;
    let mut renderer = new_renderer(&gpu, waker)?;
    // Far enough ahead that every tween has settled.
    let settled = Instant::now() + Duration::from_secs(5);
    let give_up = Instant::now() + Duration::from_secs(60);
    loop {
        renderer.poll();
        let _ = shell.pump(Instant::now());
        renderer.begin(ember_render::scale_for(sw, sh));
        shell.draw(&mut renderer, settled);
        let pixels = renderer.capture(sw, sh);
        if (renderer.images_pending() > 0 || shell.busy()) && Instant::now() < give_up {
            wake::wait(&[wake.as_fd()], 1000).map_err(|e| format!("poll: {e}"))?;
            wake.drain();
            continue;
        }
        // One more pass picks up images that landed during this one.
        if renderer.poll() {
            continue;
        }
        ember_render::save_png(path, sw, sh, &pixels)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        println!("wrote {}", path.display());
        shell.shutdown();
        return Ok(());
    }
}

struct Loop {
    args: Args,
    shell: Shell,
    // Drop order: the renderer's GL objects go while the context still exists.
    renderer: Renderer,
    glue: Option<Glue>,
    gpu: Gpu,
    /// The buffer being scanned out now.
    on_screen: Option<Bo>,
    /// The buffer committed for the next vblank, with the commit time.
    pending: Option<(Bo, Instant)>,
    /// A frame drawn and swapped while `pending` waits for its vblank, committed as soon as
    /// that flip completes.
    queued: Option<(Bo, framebuffer::Handle)>,
    pipeline: bool,
    /// Don't draw before this: half-rate animation (see `Shell::half_rate`).
    hold: Option<Instant>,
    /// Allow half-rate animation (`EMBER_KMS=fullrate` turns it off).
    half_rate: bool,
    /// Vblank sequence of the last completed flip, whether a frame was wanted right after
    /// it, and whether the next one was held for half rate.
    last_flip: Option<(u32, bool, bool)>,
    /// Vblanks between consecutive flips during animation (this stats period / whole run).
    hist: Hist,
    hist_all: Hist,
    /// The same for half-rate frames (should be all 2v).
    hist_half: Hist,
    modeset_needed: bool,
    /// True while a playback session was active on the previous frame; used to turn off the
    /// hardware video plane (plane 33) atomically on the first UI frame after playback stops.
    had_video: bool,
    dirty: bool,
    shot_path: Option<PathBuf>,
    next_stats: Instant,
    timing: Timing,
    gpu_timing: bool,
    /// Process CPU ticks at the last stats line.
    cpu_mark: u64,
    /// This thread's CPU time at the last stats line.
    main_mark: Duration,
    /// `EMBER_LATENCY`: the keys `pending` / `queued` first show, and the last reported key
    /// waiting for its images.
    lat_pending: Option<latency::Frame>,
    lat_queued: Option<latency::Frame>,
    settle: Option<latency::Settle>,
}

/// Per-frame costs for `--stats`: CPU time from draw to commit, and commit to flip
/// completion (which includes the GPU finishing the frame).
#[derive(Default)]
struct Timing {
    frames: u32,
    cpu: Duration,
    cpu_max: Duration,
    flips: u32,
    flip: Duration,
    flip_max: Duration,
    gpu: Duration,
    gpu_max: Duration,
    /// GPU time of mpv's video pass (EMBER_GPU_TIMING only).
    gpu_video: Duration,
    gpu_pre: Duration,
    video_wall: Duration,
    /// CPU split of `cpu`: app drawing, renderer submit, swap + commit.
    app: Duration,
    submit: Duration,
    /// Thread CPU time (not wall) spent in `frame`, and in its swap + commit part.
    thread: Duration,
    swap_thread: Duration,
    /// Thread CPU in mpv's render call (video frames only).
    video: Duration,
    /// Loop iterations (poll wakeups), and the thread's CPU in `warm`.
    wakes: u32,
    /// Wakeups by source: timeout, DRM, eventfd, uevent.
    by: [u32; 4],
    warm: Duration,
}

/// CPU time consumed by the calling thread.
fn thread_cpu() -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

/// Flip-to-flip intervals in vblanks while frames were wanted back to back: index 0 = one
/// vblank (60 fps), 1 = two (30 fps), 2 = three, 3 = four or more.
#[derive(Default, Clone, Copy)]
struct Hist([u32; 4]);

impl Hist {
    fn add(&mut self, vblanks: u32) {
        self.0[(vblanks.clamp(1, 4) - 1) as usize] += 1;
    }
}

impl std::fmt::Display for Hist {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n: u32 = self.0.iter().sum();
        let pct = |i: usize| {
            if n == 0 {
                0.0
            } else {
                self.0[i] as f64 * 100.0 / n as f64
            }
        };
        write!(
            f,
            "intervals={n} 1v={} ({:.1}%) 2v={} ({:.1}%) 3v={} ({:.1}%) 4+v={} ({:.1}%)",
            self.0[0],
            pct(0),
            self.0[1],
            pct(1),
            self.0[2],
            pct(2),
            self.0[3],
            pct(3)
        )
    }
}

/// Half-rate animation: how long after a flip the next frame is started.
const HALF_RATE_DELAY: Duration = Duration::from_millis(9);

/// A flip that never completes (e.g. the CRTC went away) must not wedge the loop.
const FLIP_TIMEOUT: Duration = Duration::from_secs(1);

impl Loop {
    fn run(
        &mut self,
        out: &mut Output,
        signals: &Signals,
        wake: &EventFd,
        uevents: Option<&Uevents>,
    ) -> Result<Exit, String> {
        loop {
            let now = Instant::now();
            if self.hold.is_some_and(|t| now >= t) {
                self.hold = None;
            }
            if self.shell.tick(now) {
                self.dirty = true;
            }
            self.stats(now);
            if let Some((_, at)) = &self.pending {
                if now.duration_since(*at) > FLIP_TIMEOUT {
                    eprintln!("ember: page flip timed out");
                    self.pending = None;
                    self.lat_pending = None;
                    self.commit_queued(out);
                }
            }
            if self.dirty && self.can_draw() {
                self.frame(out, now)?;
            }
            if !self.dirty
                && self.pending.is_none()
                && self.queued.is_none()
                && self.shell.session().is_none()
            {
                // Idle: let the renderer prepare its cached layers for the next animation
                // (cheap when there is nothing to do). Not during video: `present_over`
                // draws the whole UI each frame and uses no layer.
                let c = thread_cpu();
                self.renderer.warm();
                self.shell.idle();
                self.timing.warm += thread_cpu().saturating_sub(c);
            }

            let mut deadline = self.shell.next_deadline(now);
            if self.args.stats {
                deadline = deadline.min(self.next_stats);
            }
            if let Some((_, at)) = &self.pending {
                deadline = deadline.min(*at + FLIP_TIMEOUT);
            }
            if let Some(t) = self.hold {
                deadline = deadline.min(t);
            }
            let timeout = if self.dirty && self.can_draw() {
                0
            } else {
                // Round up, or the loop would wake a hair early and spin until the deadline.
                deadline
                    .saturating_duration_since(Instant::now())
                    .as_micros()
                    .div_ceil(1000)
                    .min(i32::MAX as u128) as i32
            };

            let card = &*self.gpu.gbm;
            let mut fds = vec![card.as_fd(), wake.as_fd(), signals.as_fd()];
            if let Some(u) = uevents {
                fds.push(u.as_fd());
            }
            let ready = wake::wait(&fds, timeout).map_err(|e| format!("poll: {e}"))?;
            self.timing.wakes += 1;
            match ready.iter().position(|&r| r) {
                None => self.timing.by[0] += 1,
                Some(0) => self.timing.by[1] += 1,
                Some(1) => self.timing.by[2] += 1,
                _ => self.timing.by[3] += 1,
            }

            if ready[0] {
                self.drm_events(out);
            }
            if ready[1] {
                wake.drain();
                // Decoded images, keys, sync changes, mpv events and frames.
                if self.renderer.poll() {
                    self.dirty = true;
                    if self.renderer.images_pending() == 0 {
                        release_heap();
                    }
                }
                let p = self.shell.pump(Instant::now());
                self.dirty |= p.dirty;
                if let Some(path) = p.shot {
                    self.shot_path = Some(path);
                }
                if let Some(e) = p.exit {
                    return Ok(e);
                }
            }
            if ready[2] {
                if let Some(sig) = signals.read() {
                    eprintln!("ember: signal {sig}, exiting");
                    return Ok(Exit::Quit);
                }
            }
            if ready.get(3) == Some(&true) && uevents.is_some_and(|u| u.hotplug()) {
                self.hotplug(out)?;
            }
        }
    }

    /// Whether a frame can be drawn now: the display awake, not held, nothing queued, and either no flip in
    /// flight or pipelining allowed (UI only, no modeset due, not a half-rate animation,
    /// whose frames are paced by `hold` instead).
    /// Never while the display is in standby (zero frames; `dirty` stays latched so the first
    /// frame after wake draws, and a hotplug modeset waits for it too).
    fn can_draw(&self) -> bool {
        !self.shell.asleep()
            && self.hold.is_none()
            && self.queued.is_none()
            && (self.pending.is_none()
                || (self.pipeline
                    && !self.modeset_needed
                    && self.shell.session().is_none()
                    && !(self.half_rate && self.shell.half_rate(Instant::now()))))
    }

    /// Commit the frame drawn ahead, if any, now that no flip is in flight.
    fn commit_queued(&mut self, out: &Output) {
        let Some((bo, fb)) = self.queued.take() else {
            return;
        };
        let card = &*self.gpu.gbm;
        let lat = self.lat_queued.take();
        match out.flip(card, fb) {
            Ok(()) => {
                self.pending = Some((bo, Instant::now()));
                self.lat_pending = lat;
            }
            Err(e) => {
                eprintln!("ember: page flip: {e}");
                self.dirty = true;
            }
        }
    }

    fn drm_events(&mut self, out: &Output) {
        let card = &*self.gpu.gbm;
        let Ok(events) = card.receive_events() else {
            return;
        };
        for ev in events {
            if let Event::PageFlip(flip) = ev {
                if let Some((seq, wanted, half)) = self.last_flip {
                    let d = flip.frame.wrapping_sub(seq);
                    if wanted {
                        self.hist.add(d);
                        self.hist_all.add(d);
                    } else if half {
                        self.hist_half.add(d);
                    }
                }
                // The pending buffer is on screen; the one it replaced goes back to GBM.
                if let Some((bo, at)) = self.pending.take() {
                    let t = at.elapsed();
                    self.timing.flips += 1;
                    self.timing.flip += t;
                    self.timing.flip_max = self.timing.flip_max.max(t);
                    self.on_screen = Some(bo);
                    if let Some(v) = self.shell.session() {
                        v.report_swap();
                    }
                    self.latency_flipped(Some(flip.duration));
                }
                // The frame drawn ahead goes to the next vblank right away.
                self.commit_queued(out);
                let now = Instant::now();
                if self.shell.animating(now) {
                    self.dirty = true;
                    if self.half_rate && self.pending.is_none() && self.shell.half_rate(now) {
                        // Skip one vblank: drawn mid-period, the frame lands on the vblank
                        // after next (GPU ~11 ms + CPU ~4 ms for a crossfade frame).
                        self.hold = Some(now + HALF_RATE_DELAY);
                    }
                }
                // Half-rate frames are left out of the histogram on purpose.
                let wanted = (self.dirty && self.hold.is_none()) || self.pending.is_some();
                self.last_flip = Some((flip.frame, wanted, self.hold.is_some()));
            }
        }
    }

    fn hotplug(&mut self, out: &mut Output) -> Result<(), String> {
        let card = &*self.gpu.gbm;
        let Some(mode) = out.reprobe(card) else {
            return Ok(());
        };
        let (w, h) = mode.size();
        eprintln!("ember: switching to {w}x{h}@{}", mode.vrefresh());
        out.mode = mode;
        if self.gpu.size() != (w as u32, h as u32) {
            // Buffers of the old surface must be released before it goes.
            self.pending = None;
            self.queued = None;
            self.on_screen = None;
            self.gpu.resize(w as u32, h as u32)?;
            self.shell.set_drm_display(ember_player::DrmDisplay {
                fd: self.gpu.gbm.as_fd().as_raw_fd(),
                crtc_id: out.crtc_id() as i32,
                connector_id: out.connector_id() as i32,
                render_fd: -1,
                draw_width: w as i32,
                draw_height: h as i32,
            });
        }
        // A frame drawn ahead for the old mode is not shown.
        self.queued = None;
        self.lat_queued = None;
        self.modeset_needed = true;
        self.dirty = true;
        Ok(())
    }

    fn frame(&mut self, out: &mut Output, now: Instant) -> Result<(), String> {
        let cpu0 = thread_cpu();
        let lat_start = Instant::now();
        let marks = self.shell.take_latency();
        let mut lat_video = None;
        let (w, h) = self.gpu.size();
        self.renderer.poll();
        let video = self.shell.session().zip(self.glue.as_ref());
        let raw_req = if video.is_some() {
            output::RawAtomicReq::new()
        } else {
            None
        };
        if let Some((v, glue)) = video {
            // Hardware video goes straight onto plane 33 (z0) via `raw_req`; plane 43 (z2) is
            // cleared transparent so video shines through under subtitles and the OSD.
            self.had_video = true;
            if self.gpu_timing {
                let t = Instant::now();
                self.gpu.finish();
                self.timing.gpu_pre += t.elapsed();
            }
            let c = thread_cpu();
            let wall = Instant::now();
            glue.reset_for_video();
            glue.clear_transparent();
            if let Some(req) = &raw_req {
                unsafe { v.set_atomic_request(req.as_ptr()) };
            }
            v.render(w, h);
            if raw_req.is_some() {
                unsafe { v.set_atomic_request(std::ptr::null_mut()) };
            }
            lat_video = Some(wall.elapsed());
            self.timing.video_wall += wall.elapsed();
            self.timing.video += thread_cpu().saturating_sub(c);
            if self.gpu_timing {
                // Diagnostic: mpv's pass alone, so the UI pass's GPU cost is the difference.
                let t = Instant::now();
                self.gpu.finish();
                self.timing.gpu_video += t.elapsed();
            }
        }
        self.renderer.begin(ember_render::scale_for(w, h));
        let t_app = Instant::now();
        self.shell.draw(&mut self.renderer, now);
        let t_submit = Instant::now();
        self.timing.app += t_submit - t_app;
        let again = if video.is_some() {
            // Keeps the video frame and draws the UI over it; with the OSD hidden there is
            // nothing to draw and the UI pass (state resets, buffer upload) is skipped.
            !self.renderer.is_empty() && self.renderer.present_over(w, h)
        } else {
            self.renderer.present(w, h)
        };
        let lat_presented = Instant::now();
        self.timing.submit += t_submit.elapsed();
        if let Some(path) = self.shot_path.take() {
            self.read_back(&path, w, h);
        }
        self.dirty = again || self.shell.animating(now);

        let mut lat_gpu = None;
        if self.gpu_timing {
            // Diagnostic (EMBER_GPU_TIMING=1): block until the GPU has finished the frame,
            // to tell GPU cost apart from the fence wait and scanout in the flip latency.
            let t = Instant::now();
            self.gpu.finish();
            let t = t.elapsed();
            self.timing.gpu += t;
            self.timing.gpu_max = self.timing.gpu_max.max(t);
            lat_gpu = Some(t);
        }
        let cpu_swap = thread_cpu();
        let (bo, fb) = self.gpu.swap()?;
        let card = &*self.gpu.gbm;
        let lat = (!marks.is_empty()).then(|| latency::Frame {
            marks,
            start: lat_start,
            video: lat_video,
            drawn: t_submit,
            presented: lat_presented,
            committed: Instant::now(),
            gpu: lat_gpu,
            render: self.renderer.frame_summary(),
        });
        if self.pending.is_some() {
            // Drawn ahead: committed when the flip in flight completes.
            self.queued = Some((bo, fb));
            self.lat_queued = lat;
        } else if self.modeset_needed {
            // Blocking: the buffer is on screen when this returns.
            out.modeset(card, fb)?;
            crate::boot::first_frame();
            self.modeset_needed = false;
            self.on_screen = Some(bo);
            self.lat_pending = lat;
            self.latency_flipped(None);
        } else {
            let disable_video = video.is_none() && self.had_video;
            let flip_res = if let Some(req) = &raw_req {
                out.flip_raw(card, fb, req)
            } else if disable_video {
                out.flip_and_disable_others(card, fb)
            } else {
                out.flip(card, fb)
            };
            match flip_res {
                Ok(()) => {
                    if disable_video {
                        self.had_video = false;
                    }
                    self.pending = Some((bo, Instant::now()));
                    self.lat_pending = lat;
                }
                Err(e) => {
                    // Dropped frame; the next change tries again.
                    eprintln!("ember: page flip: {e}");
                    self.dirty = false;
                }
            }
        }
        let t = now.elapsed();
        let cpu1 = thread_cpu();
        self.timing.thread += cpu1.saturating_sub(cpu0);
        self.timing.swap_thread += cpu1.saturating_sub(cpu_swap);
        self.timing.frames += 1;
        self.timing.cpu += t;
        self.timing.cpu_max = self.timing.cpu_max.max(t);
        Ok(())
    }

    /// `EMBER_LATENCY`: the frame just put on screen. Report the keys it first shows, and
    /// whether the screen they led to still waits for images.
    /// `vblank`: the flip event's kernel timestamp (CLOCK_MONOTONIC, like `Instant`), the
    /// moment the new buffer went to scanout; the loop may read the event later.
    fn latency_flipped(&mut self, vblank: Option<Duration>) {
        let now = Instant::now();
        if let Some(f) = self.lat_pending.take() {
            let shown = vblank
                .and_then(|v| monotonic().checked_sub(v))
                .and_then(|ago| now.checked_sub(ago))
                .unwrap_or(now);
            f.report(shown, now);
            let received = f.marks.iter().map(|m| m.received).min().unwrap_or(now);
            self.settle = Some(latency::Settle {
                received,
                frames: 0,
            });
        } else if let Some(s) = &mut self.settle {
            s.frames += 1;
        }
        if let Some(s) = &self.settle {
            if self.renderer.images_pending() == 0 && !self.shell.busy() {
                s.report(now);
                self.settle = None;
            } else if now - s.received > latency::Settle::LIMIT {
                eprintln!("latency: not settled after {:?}", latency::Settle::LIMIT);
                self.settle = None;
            }
        }
    }

    /// Read the back buffer just drawn, i.e. exactly what the next flip scans out
    /// (video included).
    fn read_back(&self, path: &Path, w: u32, h: u32) {
        let Some(glue) = &self.glue else {
            eprintln!("ember: shot: no GL entry points");
            return;
        };
        let px = glue.read_back(w, h);
        match ember_render::save_png(path, w, h, &px) {
            Ok(()) => eprintln!("ember: wrote {}", path.display()),
            Err(e) => eprintln!("ember: shot {}: {e}", path.display()),
        }
    }

    fn stats(&mut self, now: Instant) {
        if !self.args.stats || now < self.next_stats {
            return;
        }
        self.next_stats = now + Duration::from_secs(5);
        let t = std::mem::take(&mut self.timing);
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let avg = |d: Duration, n: u32| if n == 0 { 0.0 } else { ms(d) / n as f64 };
        let ticks = cpu_ticks();
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
        let cpu_pct = (ticks.saturating_sub(self.cpu_mark)) as f64 / hz / 5.0 * 100.0;
        self.cpu_mark = ticks;
        let main = thread_cpu();
        let main_ms = ms(main.saturating_sub(self.main_mark));
        self.main_mark = main;
        eprintln!(
            "stats: frames={} textures={:.1}MB pending={} rss={:.1}MB proc-cpu={:.1}% | last 5 s: main thread {:.0} ms (frames {:.0}, of it video {:.0}, warm {:.1}, {} wakeups: timeout/drm/event/uevent {:?}), {} frames, cpu {:.1}/{:.1} ms (app {:.1}, submit {:.1}; thread cpu {:.2}, of it swap {:.2}), flip {:.1}/{:.1} ms (avg/max)",
            self.renderer.frames_rendered(),
            self.renderer.texture_bytes() as f64 / 1048576.0,
            self.renderer.images_pending(),
            rss_mb(),
            cpu_pct,
            main_ms,
            ms(t.thread),
            ms(t.video),
            ms(t.warm),
            t.wakes,
            t.by,
            t.frames,
            avg(t.cpu, t.frames),
            ms(t.cpu_max),
            avg(t.app, t.frames),
            avg(t.submit, t.frames),
            avg(t.thread, t.frames),
            avg(t.swap_thread, t.frames),
            avg(t.flip, t.flips),
            ms(t.flip_max),
        );
        if let Some(p) = self.shell.stats() {
            eprintln!("stats: {p}");
        }
        if t.flips > 0 || self.hist.0.iter().any(|&n| n > 0) {
            eprintln!("stats: hist {}", std::mem::take(&mut self.hist));
        }
        if self.gpu_timing {
            eprintln!(
                "stats: glFinish {:.1}/{:.1} ms (avg/max), after video {:.1} ms, before video {:.1} ms, mpv render wall {:.1} ms (avg)",
                avg(t.gpu, t.frames),
                ms(t.gpu_max),
                avg(t.gpu_video, t.frames),
                avg(t.gpu_pre, t.frames),
                avg(t.video_wall, t.frames)
            );
        }
    }
}

/// Image decode threads allocate and free multi-megabyte RGBA buffers. glibc's dynamic
/// mmap threshold would soon serve those from per-thread arenas that keep the freed memory
/// (tens of MB of RSS on the Pi); a fixed threshold keeps them in mmaps that go back to
/// the kernel on free.
fn tune_malloc() {
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 256 * 1024);
    }
}

/// Hand freed heap pages back once a batch of images has been uploaded.
fn release_heap() {
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::malloc_trim(0);
    }
}

/// CLOCK_MONOTONIC now, the clock of DRM event timestamps (and of `Instant` on Linux).
fn monotonic() -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

/// utime + stime of the whole process (all threads, incl. mpv's), in clock ticks.
fn cpu_ticks() -> u64 {
    let Ok(s) = std::fs::read_to_string("/proc/self/stat") else {
        return 0;
    };
    // Fields after the parenthesised command name; utime/stime are fields 14 and 15.
    let rest = s.rsplit_once(')').map(|(_, r)| r).unwrap_or("");
    let f: Vec<&str> = rest.split_whitespace().collect();
    let n = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    n(11) + n(12)
}

/// Resident set size from /proc/self/statm (pages).
fn rss_mb() -> f64 {
    let pages = std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| {
            s.split_whitespace()
                .nth(1)
                .and_then(|n| n.parse::<u64>().ok())
        })
        .unwrap_or(0);
    (pages * unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64) as f64 / 1048576.0
}
