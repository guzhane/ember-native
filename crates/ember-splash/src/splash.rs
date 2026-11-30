use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use drm::buffer::DrmFourcc;
use drm::control::{framebuffer, Device as _};
use drm::buffer::Buffer as _;
use drm::Device as _;
use ember_core::boot;
use ember_core::Color;

use crate::output::{Card, Output};

const LOGO_PNG: &[u8] = include_bytes!("../../../assets/icons/ember_logo_224.png");
/// Animation rate. The dots move slowly; 30 Hz is smooth for them and halves the wakeups.
const FRAME: Duration = Duration::from_millis(33);
/// How often to look whether ember-app has replaced our buffer.
const WATCH: Duration = Duration::from_millis(50);
/// How long to wait for a usable EDID before the first frame, and after it.
const EDID_WAIT: Duration = Duration::from_millis(2000);
const EDID_LATE: Duration = Duration::from_millis(2000);
const EDID_POLL: Duration = Duration::from_millis(150);
/// Give up when nothing takes over (ember.service disabled or failing): fbcon comes back.
const GIVE_UP: Duration = Duration::from_secs(120);

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

/// Seconds of CLOCK_MONOTONIC: time since the kernel started, the clock systemd's
/// `*TimestampMonotonic` and ember-app's loading dots use.
pub fn mono_secs() -> f64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9
}

/// `sd_notify("READY=1")` without libsystemd. Silently nothing outside systemd.
fn notify_ready() {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};
    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else { return };
    let bytes = path.as_encoded_bytes();
    let addr = match bytes.first() {
        Some(b'@') => SocketAddr::from_abstract_name(&bytes[1..]),
        _ => SocketAddr::from_pathname(&path),
    };
    if let (Ok(sock), Ok(addr)) = (UnixDatagram::unbound(), addr) {
        let _ = sock.send_to_addr(b"READY=1", &addr);
    }
}

struct Logo {
    w: usize,
    h: usize,
    rgba: Vec<u8>,
}

fn logo() -> Result<Logo, String> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(LOGO_PNG));
    dec.set_transformations(png::Transformations::EXPAND);
    let mut reader = dec.read_info().map_err(|e| format!("logo: {e}"))?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("logo: too big")?];
    let info = reader.next_frame(&mut buf).map_err(|e| format!("logo: {e}"))?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return Err(format!("logo: want 8-bit RGBA, got {:?}", info.color_type));
    }
    buf.truncate(info.buffer_size());
    Ok(Logo {
        w: info.width as usize,
        h: info.height as usize,
        rgba: buf,
    })
}

/// XRGB in a u32, the dumb buffer's little-endian ARGB8888 layout (alpha forced opaque).
fn px(r: f32, g: f32, b: f32) -> u32 {
    let c = |v: f32| (v.round().clamp(0.0, 255.0)) as u32;
    0xFF00_0000 | c(r) << 16 | c(g) << 8 | c(b)
}

fn mix(bg: Color, fg: (f32, f32, f32), a: f32) -> u32 {
    let l = |b: u8, f: f32| b as f32 * (1.0 - a) + f * a;
    px(l(bg.r(), fg.0), l(bg.g(), fg.1), l(bg.b(), fg.2))
}

/// The frame painter: canvas coordinates (1920x1080) offset to centre on the actual mode.
struct Painter<'a> {
    pix: &'a mut [u32],
    stride: usize,
    w: i32,
    h: i32,
    dx: i32,
    dy: i32,
}

impl Painter<'_> {
    fn put(&mut self, x: i32, y: i32, v: u32) {
        let (x, y) = (x + self.dx, y + self.dy);
        if x >= 0 && y >= 0 && x < self.w && y < self.h {
            self.pix[y as usize * self.stride + x as usize] = v;
        }
    }

    fn background(&mut self) {
        let bg = mix(boot::BG, (0.0, 0.0, 0.0), 0.0);
        self.pix.fill(bg);
    }

    fn logo(&mut self, logo: &Logo) {
        for y in 0..logo.h {
            for x in 0..logo.w {
                let p = &logo.rgba[(y * logo.w + x) * 4..][..4];
                let a = p[3] as f32 / 255.0;
                let v = mix(boot::BG, (p[0] as f32, p[1] as f32, p[2] as f32), a);
                self.put(boot::LOGO_X as i32 + x as i32, boot::LOGO_Y as i32 + y as i32, v);
            }
        }
    }

    /// The dots' box: background, then each dot with an anti-aliased edge.
    fn dots(&mut self, t: f64) {
        let area = boot::dots_rect();
        let (x0, y0) = (area.x.floor() as i32, area.y.floor() as i32);
        let (x1, y1) = (area.right().ceil() as i32, area.bottom().ceil() as i32);
        let fg = (boot::DOT.r() as f32, boot::DOT.g() as f32, boot::DOT.b() as f32);
        let rad = boot::DOT_D / 2.0;
        let alphas: Vec<(f32, f32, f32)> = (0..boot::DOTS)
            .map(|i| {
                let (cx, cy) = boot::dot_rect(i).center();
                (cx, cy, boot::dot_alpha(i, t))
            })
            .collect();
        for y in y0..y1 {
            for x in x0..x1 {
                // Pixel centre.
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let mut a = 0.0f32;
                for &(cx, cy, k) in &alphas {
                    let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                    let cov = (rad + 0.5 - d).clamp(0.0, 1.0);
                    a = a.max(cov * k);
                }
                self.put(x, y, mix(boot::BG, fg, a));
            }
        }
    }
}

/// Block the signals into a flag; the main loop polls it between frames.
fn catch_signals() {
    for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        unsafe { libc::signal(s, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t) };
    }
}

/// `DRM_IOCTL_MODE_CLOSEFB` (Linux 6.8+): forget the framebuffer handle without switching
/// off the plane that shows it, so the frame stays up after we exit (when another client
/// still has the card open; otherwise the last close restores fbcon anyway).
fn close_fb(card: &Card, fb: framebuffer::Handle) -> bool {
    #[repr(C)]
    struct CloseFb {
        fb_id: u32,
        pad: u32,
    }
    const DRM_IOCTL_MODE_CLOSEFB: libc::c_ulong = 0xC008_64D0;
    let mut arg = CloseFb { fb_id: fb.into(), pad: 0 };
    let fd = std::os::fd::AsFd::as_fd(card).as_raw_fd();
    unsafe { libc::ioctl(fd, DRM_IOCTL_MODE_CLOSEFB as _, &mut arg) == 0 }
}

/// `/run/ember-splash.hold` with our pid while we hold DRM master; removed on drop, so on
/// every exit path too (ember-app ignores it once the pid is gone, e.g. after SIGKILL).
struct Hold;

impl Hold {
    fn new() -> Hold {
        if let Err(e) = std::fs::write(crate::output::SPLASH_HOLD, std::process::id().to_string()) {
            eprintln!("ember-splash: {}: {e}", crate::output::SPLASH_HOLD);
        }
        Hold
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(crate::output::SPLASH_HOLD);
    }
}

fn is_1080p(out: &Output) -> bool {
    out.mode.size() == (1920, 1080)
}

/// CEA-861 VIC 16, 1920x1080p60 (148.5 MHz): the timing EDIDs list for 1080p60.
fn cea_1080p60() -> drm::control::Mode {
    let mut name = [0 as std::ffi::c_char; 32];
    for (d, s) in name.iter_mut().zip(b"1920x1080") {
        *d = *s as std::ffi::c_char;
    }
    drm::control::Mode::from(drm_ffi::drm_mode_modeinfo {
        clock: 148_500,
        hdisplay: 1920,
        hsync_start: 2008,
        hsync_end: 2052,
        htotal: 2200,
        hskew: 0,
        vdisplay: 1080,
        vsync_start: 1084,
        vsync_end: 1089,
        vtotal: 1125,
        vscan: 0,
        vrefresh: 60,
        flags: 0x1 | 0x4, // +hsync +vsync
        type_: 0x40,      // DRM_MODE_TYPE_DRIVER
        name,
    })
}

pub fn run() -> Result<(), String> {
    let r = splash();
    // Whatever happened, don't hold ember.service back (Type=notify).
    notify_ready();
    r
}

fn splash() -> Result<(), String> {
    let t_start = mono_secs();
    catch_signals();
    let logo = logo()?;
    let card = Card::open_waiting(None)?;
    // We are master now (nothing else runs this early). ember.service may start as soon as we
    // are READY: it waits on this file, not on READY, before opening the card.
    let hold = Hold::new();
    notify_ready();
    // The boot-time EDID read often fails behind the soundbar and comes good a second or two
    // later. The EDID matters beyond the mode list: dw-hdmi picks HDMI vs DVI mode (audio,
    // infoframes) when the encoder is enabled, and ember-app's commit of the same mode later
    // is only a plane update. So: forced probes (as master) until 1080p is listed, for a while.
    let t0 = Instant::now();
    let mut out = Output::probe_with(&card, None, 0)?;
    while !is_1080p(&out) && t0.elapsed() < EDID_WAIT {
        std::thread::sleep(EDID_POLL);
        out = Output::probe_with(&card, None, 0)?;
    }
    let edid_late = !is_1080p(&out);
    if edid_late {
        // Show the logo in the mode ember-app will almost certainly pick (the projector's
        // native one) and keep probing; see below.
        eprintln!(
            "ember-splash: sink lists no 1080p after {} ms (EDID?): CEA 1920x1080@60 for now instead of {}x{}",
            t0.elapsed().as_millis(),
            out.mode.size().0,
            out.mode.size().1
        );
        out.mode = cea_1080p60();
    } else {
        eprintln!("ember-splash: EDID ok after {} ms", t0.elapsed().as_millis());
    }
    let (w, h) = out.size();
    let mut db = card
        .create_dumb_buffer((w, h), DrmFourcc::Argb8888, 32)
        .map_err(|e| format!("dumb buffer: {e}"))?;
    let stride = db.pitch() as usize / 4;
    let fb = card
        .add_framebuffer(&db, 32, 32)
        .map_err(|e| format!("framebuffer: {e}"))?;
    let mut map = card
        .map_dumb_buffer(&mut db)
        .map_err(|e| format!("map: {e}"))?;
    let pix: &mut [u32] = unsafe {
        let b = map.as_mut();
        std::slice::from_raw_parts_mut(b.as_mut_ptr() as *mut u32, b.len() / 4)
    };
    let mut p = Painter {
        pix,
        stride,
        w: w as i32,
        h: h as i32,
        dx: (w as i32 - 1920) / 2,
        dy: (h as i32 - 1080) / 2,
    };
    p.background();
    p.logo(&logo);
    p.dots(mono_secs());
    out.modeset(&card, fb)?;
    let shown = mono_secs();
    if edid_late {
        // Still master: animate, and once the EDID reads, switch the CRTC off and on so the
        // encoder comes up in HDMI mode, before ember-app takes the screen.
        let until = Instant::now() + EDID_LATE;
        let mut next_probe = Instant::now();
        while Instant::now() < until && !STOP.load(Ordering::Relaxed) {
            if Instant::now() >= next_probe {
                next_probe = Instant::now() + EDID_POLL;
                if Output::probe_with(&card, None, 0).is_ok_and(|o| is_1080p(&o)) {
                    match out.reenable(&card) {
                        Ok(()) => eprintln!(
                            "ember-splash: EDID ok at {:.3} s since boot: output re-enabled (HDMI mode)",
                            mono_secs()
                        ),
                        Err(e) => eprintln!("ember-splash: re-enable: {e}"),
                    }
                    break;
                }
            }
            p.dots(mono_secs());
            std::thread::sleep(FRAME);
        }
    }
    // Let ember-app's open become master (see the top of main.rs). Keep the fd.
    if let Err(e) = card.release_master_lock() {
        eprintln!("ember-splash: drop master: {e}");
    }
    drop(hold);
    notify_ready();
    eprintln!(
        "ember-splash: {}x{} on plane {}: first frame at {shown:.3} s since boot (started {t_start:.3})",
        w,
        h,
        u32::from(out.plane())
    );

    let begun = Instant::now();
    let mut next_watch = begun;
    let mut frames = 0u64;
    loop {
        if STOP.load(Ordering::Relaxed) {
            let kept = close_fb(&card, fb);
            eprintln!(
                "ember-splash: stopped at {:.3} s ({frames} frames){}",
                mono_secs(),
                if kept { "; frame left on screen" } else { "" }
            );
            return Ok(());
        }
        let now = Instant::now();
        if now >= next_watch {
            next_watch = now + WATCH;
            match card.get_plane(out.plane()).map(|pl| pl.framebuffer()) {
                Ok(Some(cur)) if cur == fb => {}
                other => {
                    eprintln!(
                        "ember-splash: handed over at {:.3} s since boot ({frames} frames, plane now {:?})",
                        mono_secs(),
                        other.ok().flatten().map(u32::from)
                    );
                    return Ok(());
                }
            }
            if now - begun > GIVE_UP {
                eprintln!("ember-splash: nothing took over in {} s; exiting", GIVE_UP.as_secs());
                return Ok(());
            }
        }
        p.dots(mono_secs());
        frames += 1;
        std::thread::sleep(FRAME);
    }
}

// ---- --shot: read back the scanned-out buffer -------------------------------------------

/// Save what the UI plane scans out right now as a PNG. Root only (GETFB2 hands out buffer
/// handles to the master or CAP_SYS_ADMIN). Works for the splash's dumb buffer and for
/// ember-app's GBM buffers alike: the buffer is exported as a dma-buf and mapped.
pub fn shot(path: &Path) -> Result<(), String> {
    let card = Card::open(None)?;
    // The topmost plane showing something (no connector probe: a forced one could send a
    // hotplug event to the app on screen).
    let mut best: Option<(u64, drm::control::plane::Handle, framebuffer::Handle)> = None;
    for h in card.plane_handles().map_err(|e| format!("planes: {e}"))? {
        let Ok(Some(fb)) = card.get_plane(h).map(|p| p.framebuffer()) else { continue };
        let z = zpos(&card, h).unwrap_or(0);
        eprintln!("ember-splash: plane {} zpos {z} shows fb {}", u32::from(h), u32::from(fb));
        if best.is_none_or(|(bz, _, _)| z >= bz) {
            best = Some((z, h, fb));
        }
    }
    let (_, plane, fb) = best.ok_or("no plane shows anything (display off?)")?;
    let info = card
        .get_planar_framebuffer(fb)
        .map_err(|e| format!("GETFB2 (root?): {e:?}"))?;
    let (w, h) = info.size();
    let fmt = info.pixel_format();
    if !matches!(fmt, DrmFourcc::Argb8888 | DrmFourcc::Xrgb8888) {
        return Err(format!("unsupported format {fmt:?}"));
    }
    if let Some(m) = info.modifier() {
        if u64::from(m) != 0 {
            return Err(format!("tiled/compressed buffer (modifier {:#x})", u64::from(m)));
        }
    }
    let handle = info.buffers()[0].ok_or("no buffer handle (not root?)")?;
    let (pitch, offset) = (info.pitches()[0] as usize, info.offsets()[0] as usize);
    let dmabuf = card
        .buffer_to_prime_fd(handle, libc::O_CLOEXEC as u32)
        .map_err(|e| format!("prime export: {e}"))?;
    let len = offset + pitch * h as usize;
    let rgba = unsafe {
        let ptr = libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ,
            libc::MAP_SHARED,
            dmabuf.as_raw_fd(),
            0,
        );
        if ptr == libc::MAP_FAILED {
            return Err(format!("mmap: {}", std::io::Error::last_os_error()));
        }
        dma_buf_sync(dmabuf.as_raw_fd(), true);
        let src = std::slice::from_raw_parts(ptr as *const u8, len);
        let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
        for y in 0..h as usize {
            let row = &src[offset + y * pitch..][..w as usize * 4];
            for [b, g, r, _] in row.as_chunks::<4>().0 {
                // Little-endian ARGB8888: B G R A in memory.
                rgba.extend_from_slice(&[*r, *g, *b, 255]);
            }
        }
        dma_buf_sync(dmabuf.as_raw_fd(), false);
        libc::munmap(ptr, len);
        rgba
    };
    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .and_then(|mut wr| wr.write_image_data(&rgba))
        .map_err(|e| format!("png: {e}"))?;
    println!(
        "wrote {} ({w}x{h} {fmt:?}, fb {}, plane {}) at {:.3} s since boot",
        path.display(),
        u32::from(fb),
        u32::from(plane),
        mono_secs()
    );
    Ok(())
}

fn zpos(card: &Card, h: drm::control::plane::Handle) -> Option<u64> {
    let props = card.get_properties(h).ok()?;
    let (ids, vals) = props.as_props_and_values();
    ids.iter().zip(vals).find_map(|(&id, &v)| {
        let info = card.get_property(id).ok()?;
        (info.name().to_bytes() == b"zpos").then_some(v)
    })
}

/// `DMA_BUF_IOCTL_SYNC` around CPU reads of a buffer the display/GPU wrote.
fn dma_buf_sync(fd: i32, start: bool) {
    const DMA_BUF_SYNC_READ: u64 = 1;
    const DMA_BUF_SYNC_END: u64 = 1 << 2;
    // _IOW('b', 0, struct dma_buf_sync { __u64 flags; })
    const DMA_BUF_IOCTL_SYNC: libc::c_ulong = 0x4008_6200;
    let flags: u64 = DMA_BUF_SYNC_READ | if start { 0 } else { DMA_BUF_SYNC_END };
    unsafe { libc::ioctl(fd, DMA_BUF_IOCTL_SYNC as _, &flags) };
}
