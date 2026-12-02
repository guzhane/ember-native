//! KMS side of the Pi backend: find the display card, (re)probe the HDMI connector, pick
//! the 1080p60 mode and the UI plane, and drive atomic commits.
//!
//! Plane layout on sun4i-drm (H6 DE3 mixer, see docs/pi-app.md): plane 33 is the only
//! YUV-capable (VI) layer, an overlay at zpos 0; 39 is the RGB primary at zpos 1; 43 and 47
//! are RGB overlays at zpos 2 and 3. The UI goes on the lowest RGB-only overlay above the
//! primary (43), which keeps the VI layer free for decoded video and needs no zpos change.
//! The primary is switched off so nothing (e.g. the fbcon console) shows through.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use drm::buffer::DrmFourcc;
use drm::control::{
    self, atomic::AtomicModeReq, connector, crtc, dumbbuffer::DumbBuffer, framebuffer, plane,
    property, AtomicCommitFlags, Device as _, Mode, ModeFlags, ModeTypeFlags, PlaneType,
    ResourceHandle,
};
use drm::{ClientCapability, Device as _};

/// An open DRM device with atomic modesetting enabled.
pub struct Card {
    file: File,
    path: PathBuf,
}

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.file.as_fd()
    }
}
impl drm::Device for Card {}
impl control::Device for Card {}

/// How long startup waits for a usable display node.
const OPEN_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

impl Card {
    /// Open `path`, or the first `/dev/dri/card*` that has connectors. On the Pi there are
    /// two cards (sun4i-drm for display, panfrost for the GPU) and their numbering is not
    /// guaranteed, so look for the one that can drive a screen.
    pub fn open(path: Option<&Path>) -> Result<Card, String> {
        let candidates: Vec<PathBuf> = match path {
            Some(p) => vec![p.to_path_buf()],
            None => {
                let mut v: Vec<PathBuf> = std::fs::read_dir("/dev/dri")
                    .map_err(|e| format!("/dev/dri: {e}"))?
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| {
                        p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.starts_with("card"))
                    })
                    .collect();
                v.sort();
                v
            }
        };
        let mut why = Vec::new();
        for p in candidates {
            match Card::try_open(&p) {
                Ok(card) => return Ok(card),
                Err(e) => why.push(format!("{}: {e}", p.display())),
            }
        }
        Err(format!("no usable DRM card ({})", why.join("; ")))
    }

    /// [`Card::open`], retried for a few seconds. At boot the service can start in the moment
    /// between the display node appearing and udev giving it the `video` group (EACCES), or
    /// before the display driver has bound at all; a retry beats a failed start and a restart.
    pub fn open_waiting(path: Option<&Path>) -> Result<Card, String> {
        let deadline = std::time::Instant::now() + OPEN_WAIT;
        loop {
            match Card::open(path) {
                Ok(card) => return Ok(card),
                Err(e) if std::time::Instant::now() >= deadline => return Err(e),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
            }
        }
    }

    fn try_open(path: &Path) -> Result<Card, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| e.to_string())?;
        let card = Card {
            file,
            path: path.to_path_buf(),
        };
        let res = card
            .resource_handles()
            .map_err(|e| format!("not a KMS device ({e})"))?;
        if res.connectors().is_empty() || res.crtcs().is_empty() {
            return Err("no connectors".into());
        }
        card.set_client_capability(ClientCapability::UniversalPlanes, true)
            .map_err(|e| format!("universal planes: {e}"))?;
        card.set_client_capability(ClientCapability::Atomic, true)
            .map_err(|e| format!("atomic: {e}"))?;
        Ok(card)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn props<H: ResourceHandle>(&self, h: H) -> Result<HashMap<String, property::Handle>, String> {
        let set = self
            .get_properties(h)
            .map_err(|e| format!("properties: {e}"))?;
        let mut map = HashMap::new();
        for (&id, _) in set.iter() {
            if let Ok(info) = self.get_property(id) {
                map.insert(info.name().to_string_lossy().into_owned(), id);
            }
        }
        Ok(map)
    }

    /// Current value of a property by name.
    fn prop_value<H: ResourceHandle>(&self, h: H, name: &str) -> Option<u64> {
        let set = self.get_properties(h).ok()?;
        let found = set.iter().find_map(|(&id, &v)| {
            let info = self.get_property(id).ok()?;
            (info.name().to_bytes() == name.as_bytes()).then_some(v)
        });
        found
    }
}

// ---- the boot splash handoff ---------------------------------------------------------------

/// ember-splash holds this (its pid inside) from its start until it has dropped DRM master.
pub const SPLASH_HOLD: &str = "/run/ember-splash.hold";
const SPLASH_WAIT: Duration = Duration::from_secs(6);

/// Wait while ember-splash holds the display: a card opened while another client is master
/// never becomes master. Returns at once without a splash; gives up after a few seconds, or
/// when the pid in the file is gone (a killed splash).
pub fn wait_for_splash() {
    let t = std::time::Instant::now();
    let mut waited = false;
    while let Ok(pid) = std::fs::read_to_string(SPLASH_HOLD) {
        let alive = Path::new("/proc").join(pid.trim()).exists();
        if !alive || t.elapsed() >= SPLASH_WAIT {
            eprintln!("ember: ignoring {SPLASH_HOLD} (splash {})", if alive { "too slow" } else { "gone" });
            break;
        }
        waited = true;
        std::thread::sleep(Duration::from_millis(10));
    }
    if waited {
        eprintln!("ember: waited {} ms for ember-splash to release the display", t.elapsed().as_millis());
    }
}

// ---- mode and plane choice (pure, so they can be unit tested) ---------------------------

/// What `pick_mode` needs to know about a mode.
#[derive(Clone, Copy, Debug)]
pub struct ModeSummary {
    pub w: u16,
    pub h: u16,
    /// Exact refresh in mHz: `vrefresh()` rounds 59.94 up to 60.
    pub refresh_mhz: u32,
    pub interlaced: bool,
    pub preferred: bool,
}

impl ModeSummary {
    fn of(m: &Mode) -> Self {
        let (w, h) = m.size();
        let (htotal, vtotal) = (m.hsync().2 as u64, m.vsync().2 as u64);
        let refresh_mhz = (m.clock() as u64 * 1_000_000)
            .checked_div(htotal * vtotal)
            .unwrap_or(0) as u32;
        ModeSummary {
            w,
            h,
            refresh_mhz,
            interlaced: m.flags().contains(ModeFlags::INTERLACE),
            preferred: m.mode_type().contains(ModeTypeFlags::PREFERRED),
        }
    }
}

/// Progressive 1920x1080 closest to 60.000 Hz (the projector's native mode); failing that
/// the sink's preferred mode, then the first progressive one.
pub fn pick_mode(modes: &[ModeSummary]) -> Option<usize> {
    let fhd = modes
        .iter()
        .enumerate()
        .filter(|(_, m)| m.w == 1920 && m.h == 1080 && !m.interlaced)
        .min_by_key(|(_, m)| m.refresh_mhz.abs_diff(60_000))
        .map(|(i, _)| i);
    fhd.or_else(|| modes.iter().position(|m| m.preferred && !m.interlaced))
        .or_else(|| modes.iter().position(|m| !m.interlaced))
        .or(if modes.is_empty() { None } else { Some(0) })
}

fn has_1080p(modes: &[ModeSummary]) -> bool {
    modes
        .iter()
        .any(|m| m.w == 1920 && m.h == 1080 && !m.interlaced)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Primary,
    Overlay,
    Cursor,
}

/// What `pick_plane` needs to know about a plane that can reach our CRTC.
#[derive(Clone, Copy, Debug)]
pub struct PlaneSummary {
    pub id: u32,
    pub kind: Kind,
    /// Takes ARGB8888 (the GBM surface format).
    pub argb: bool,
    /// Takes NV12: a video-capable layer, kept free for decoded frames.
    pub yuv: bool,
    pub zpos: Option<u64>,
}

/// The UI plane: `forced` if it takes ARGB8888; otherwise the lowest RGB-only overlay
/// stacked above the primary (so video can later go on the primary or the VI layer under
/// it); then any ARGB overlay; the primary only as a last resort.
pub fn pick_plane(planes: &[PlaneSummary], forced: Option<u32>) -> Option<usize> {
    if let Some(id) = forced {
        return planes.iter().position(|p| p.id == id && p.argb);
    }
    let primary_z = planes
        .iter()
        .find(|p| p.kind == Kind::Primary)
        .and_then(|p| p.zpos);
    let overlay = |p: &&PlaneSummary| p.kind == Kind::Overlay && p.argb;
    let above = |p: &PlaneSummary| match (p.zpos, primary_z) {
        (Some(z), Some(pz)) => z > pz,
        _ => true,
    };
    let best = planes
        .iter()
        .enumerate()
        .filter(|(_, p)| overlay(p) && !p.yuv && above(p))
        .min_by_key(|(_, p)| p.zpos.unwrap_or(0))
        .map(|(i, _)| i);
    best.or_else(|| planes.iter().position(|p| overlay(&p) && !p.yuv))
        .or_else(|| planes.iter().position(|p| overlay(&p)))
        .or_else(|| {
            planes
                .iter()
                .position(|p| p.kind == Kind::Primary && p.argb)
        })
}

// ---- the output ---------------------------------------------------------------------------

/// One connector -> CRTC -> UI plane pipeline.
pub struct Output {
    connector: connector::Handle,
    /// `card0-HDMI-A-1`: the sysfs name, for the `detect` fallback.
    sysfs_name: String,
    crtc: crtc::Handle,
    plane: plane::Handle,
    /// Other planes on our CRTC, switched off at modeset.
    others: Vec<plane::Handle>,
    primary: Option<plane::Handle>,
    pub mode: Mode,
    connector_props: HashMap<String, property::Handle>,
    crtc_props: HashMap<String, property::Handle>,
    plane_props: HashMap<plane::Handle, HashMap<String, property::Handle>>,
    /// Set when the driver refused a CRTC with its primary plane off: a black buffer on
    /// the primary (stacked under the UI plane) stands in for "nothing".
    black: Option<(DumbBuffer, framebuffer::Handle)>,
}

impl Output {
    /// Probe the first connected connector and set up the pipeline (no commit yet).
    pub fn probe(card: &Card, forced_plane: Option<u32>) -> Result<Output, String> {
        Output::probe_with(card, forced_plane, 3)
    }

    /// [`Output::probe`] with `retries` EDID re-reads when 1080p is missing (ember-splash
    /// passes 0: it must not hold the boot up, and ember-app retries after it).
    pub fn probe_with(
        card: &Card,
        forced_plane: Option<u32>,
        retries: u32,
    ) -> Result<Output, String> {
        let res = card
            .resource_handles()
            .map_err(|e| format!("resources: {e}"))?;
        let card_name = card
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("card0")
            .to_string();
        let mut found = None;
        for &h in res.connectors() {
            let info = probe_connector(card, &card_name, h, retries)?;
            if info.state() == connector::State::Connected && !info.modes().is_empty() {
                found = Some(info);
                break;
            }
        }
        let info = found.ok_or("no connected display (HDMI unplugged or the sink is off?)")?;
        let sysfs_name = sysfs_name(&card_name, &info);
        let mode = choose(info.modes()).ok_or("connector has no modes")?;

        // First CRTC any of the connector's encoders can drive.
        let crtc = info
            .encoders()
            .iter()
            .filter_map(|&e| card.get_encoder(e).ok())
            .flat_map(|e| res.filter_crtcs(e.possible_crtcs()))
            .next()
            .ok_or("no CRTC for the connector")?;

        let mut summaries = Vec::new();
        let mut handles = Vec::new();
        for h in card.plane_handles().map_err(|e| format!("planes: {e}"))? {
            let Ok(p) = card.get_plane(h) else { continue };
            if !res.filter_crtcs(p.possible_crtcs()).contains(&crtc) {
                continue;
            }
            let kind = match card.prop_value(h, "type") {
                Some(t) if t == PlaneType::Primary as u64 => Kind::Primary,
                Some(t) if t == PlaneType::Cursor as u64 => Kind::Cursor,
                _ => Kind::Overlay,
            };
            let formats = p.formats();
            summaries.push(PlaneSummary {
                id: u32::from(h),
                kind,
                argb: formats.contains(&(DrmFourcc::Argb8888 as u32)),
                yuv: formats.contains(&(DrmFourcc::Nv12 as u32)),
                zpos: card.prop_value(h, "zpos"),
            });
            handles.push(h);
        }
        let pick = pick_plane(&summaries, forced_plane).ok_or(match forced_plane {
            Some(id) => format!("plane {id} does not exist on this CRTC or lacks ARGB8888"),
            None => "no plane takes ARGB8888".to_string(),
        })?;
        let plane = handles[pick];
        let primary = summaries
            .iter()
            .position(|p| p.kind == Kind::Primary)
            .map(|i| handles[i]);
        let others = handles.iter().copied().filter(|&h| h != plane).collect();
        eprintln!(
            "ember: {} {} -> crtc {} -> plane {} ({:?}, zpos {:?}); planes: {}",
            card.path().display(),
            sysfs_name,
            u32::from(crtc),
            u32::from(plane),
            summaries[pick].kind,
            summaries[pick].zpos,
            summaries
                .iter()
                .map(|p| format!(
                    "{}:{:?}{}{} z{}",
                    p.id,
                    p.kind,
                    if p.argb { "+argb" } else { "" },
                    if p.yuv { "+yuv" } else { "" },
                    p.zpos.map_or("?".into(), |z| z.to_string())
                ))
                .collect::<Vec<_>>()
                .join(", ")
        );

        let mut plane_props = HashMap::new();
        for &h in &handles {
            plane_props.insert(h, card.props(h)?);
        }
        Ok(Output {
            connector: info.handle(),
            sysfs_name,
            crtc,
            plane,
            others,
            primary,
            mode,
            connector_props: card.props(info.handle())?,
            crtc_props: card.props(crtc)?,
            plane_props,
            black: None,
        })
    }

    /// Re-read the connector after a hotplug uevent. Returns the mode to switch to if the
    /// sink is connected and its best mode differs from the current one.
    pub fn reprobe(&mut self, card: &Card) -> Option<Mode> {
        let card_name = card
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("card0")
            .to_string();
        let info = probe_connector(card, &card_name, self.connector, 3).ok()?;
        let state = info.state();
        eprintln!(
            "ember: hotplug: {} {:?}, {} modes",
            self.sysfs_name,
            state,
            info.modes().len()
        );
        if state != connector::State::Connected {
            return None;
        }
        choose(info.modes()).filter(|m| *m != self.mode)
    }

    pub fn size(&self) -> (u32, u32) {
        let (w, h) = self.mode.size();
        (w as u32, h as u32)
    }

    /// The UI plane (ember-splash, which compiles this file too, watches it for the handoff).
    #[allow(dead_code)]
    pub fn plane(&self) -> plane::Handle {
        self.plane
    }

    #[allow(dead_code)]
    pub fn crtc_id(&self) -> u32 {
        u32::from(self.crtc)
    }

    #[allow(dead_code)]
    pub fn connector_id(&self) -> u32 {
        u32::from(self.connector)
    }

    /// Full modeset showing `fb` on the UI plane, blocking until it is on screen.
    pub fn modeset(&mut self, card: &Card, fb: framebuffer::Handle) -> Result<(), String> {
        let first = self.black.is_none();
        match self.commit_modeset(card, fb) {
            Ok(()) => return Ok(()),
            Err(e) if first && self.primary.is_some() => {
                eprintln!("ember: modeset with the primary plane off failed ({e}); retrying with a black primary");
            }
            Err(e) => return Err(format!("modeset: {e}")),
        }
        let (w, h) = self.size();
        let mut db = card
            .create_dumb_buffer((w, h), DrmFourcc::Xrgb8888, 32)
            .map_err(|e| format!("dumb buffer: {e}"))?;
        if let Ok(mut map) = card.map_dumb_buffer(&mut db) {
            map.as_mut().fill(0);
        }
        let black = card
            .add_framebuffer(&db, 24, 32)
            .map_err(|e| format!("black fb: {e}"))?;
        self.black = Some((db, black));
        self.commit_modeset(card, fb)
            .map_err(|e| format!("modeset: {e}"))
    }

    fn commit_modeset(&self, card: &Card, fb: framebuffer::Handle) -> std::io::Result<()> {
        let blob = card.create_property_blob(&self.mode)?;
        let mut req = AtomicModeReq::new();
        req.add_property(
            self.connector,
            self.connector_props["CRTC_ID"],
            property::Value::CRTC(Some(self.crtc)),
        );
        req.add_property(self.crtc, self.crtc_props["MODE_ID"], blob);
        req.add_property(
            self.crtc,
            self.crtc_props["ACTIVE"],
            property::Value::Boolean(true),
        );
        let (w, h) = self.size();
        self.place(&mut req, self.plane, Some(fb), w, h);
        for &p in &self.others {
            match &self.black {
                Some((_, black)) if Some(p) == self.primary => {
                    self.place(&mut req, p, Some(*black), w, h)
                }
                _ => self.place(&mut req, p, None, w, h),
            }
        }
        let result = card.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, req);
        if let property::Value::Blob(id) = blob {
            // The committed state holds its own reference.
            let _ = card.destroy_property_blob(id);
        }
        result
    }

    /// Switch the CRTC off and on again, same mode and planes. That re-runs the encoder
    /// enable, which is where dw-hdmi picks HDMI vs DVI mode from the EDID it has: ember-splash
    /// needs it when the EDID arrives after its first modeset. The sink resyncs.
    #[allow(dead_code)]
    pub fn reenable(&self, card: &Card) -> std::io::Result<()> {
        for on in [false, true] {
            let mut req = AtomicModeReq::new();
            req.add_property(
                self.crtc,
                self.crtc_props["ACTIVE"],
                property::Value::Boolean(on),
            );
            card.atomic_commit(AtomicCommitFlags::ALLOW_MODESET, req)?;
        }
        Ok(())
    }

    /// Show `fb` at the next vblank; a page-flip event on the card fd says when.
    pub fn flip(&self, card: &Card, fb: framebuffer::Handle) -> std::io::Result<()> {
        let mut req = AtomicModeReq::new();
        req.add_property(
            self.plane,
            self.plane_props[&self.plane]["FB_ID"],
            property::Value::Framebuffer(Some(fb)),
        );
        card.atomic_commit(
            AtomicCommitFlags::NONBLOCK | AtomicCommitFlags::PAGE_FLIP_EVENT,
            req,
        )
    }

    /// Show `fb` on the UI plane while also switching off every other plane (e.g. plane 33 after
    /// hardware video playback stops), atomically on the next vblank.
    #[allow(dead_code)]
    pub fn flip_and_disable_others(
        &self,
        card: &Card,
        fb: framebuffer::Handle,
    ) -> std::io::Result<()> {
        let mut req = AtomicModeReq::new();
        req.add_property(
            self.plane,
            self.plane_props[&self.plane]["FB_ID"],
            property::Value::Framebuffer(Some(fb)),
        );
        let (w, h) = self.size();
        for &p in &self.others {
            match &self.black {
                Some((_, black)) if Some(p) == self.primary => {
                    self.place(&mut req, p, Some(*black), w, h)
                }
                _ => self.place(&mut req, p, None, w, h),
            }
        }
        card.atomic_commit(
            AtomicCommitFlags::NONBLOCK | AtomicCommitFlags::PAGE_FLIP_EVENT,
            req,
        )
    }

    /// Commit a `libdrm` atomic request that mpv (`v4l2request-overlay`) populated with the
    /// hardware video plane's properties, adding our UI plane's `FB_ID` so both flip together.
    #[allow(dead_code)]
    pub fn flip_raw(
        &self,
        card: &Card,
        fb: framebuffer::Handle,
        req: &RawAtomicReq,
    ) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;
        let fb_prop = u32::from(self.plane_props[&self.plane]["FB_ID"]);
        req.add_property(u32::from(self.plane), fb_prop, u32::from(fb) as u64);
        // DRM_MODE_PAGE_FLIP_EVENT (0x01) | DRM_MODE_ATOMIC_NONBLOCK (0x0200)
        req.commit(card.as_fd().as_raw_fd(), 0x0201)
    }

    /// Full-screen placement of `fb` on plane `p`, or switch `p` off.
    fn place(
        &self,
        req: &mut AtomicModeReq,
        p: plane::Handle,
        fb: Option<framebuffer::Handle>,
        w: u32,
        h: u32,
    ) {
        use property::Value::*;
        let props = &self.plane_props[&p];
        let Some(fb) = fb else {
            req.add_property(p, props["FB_ID"], Framebuffer(None));
            req.add_property(p, props["CRTC_ID"], CRTC(None));
            return;
        };
        req.add_property(p, props["FB_ID"], Framebuffer(Some(fb)));
        req.add_property(p, props["CRTC_ID"], CRTC(Some(self.crtc)));
        // SRC_* are 16.16 fixed point.
        req.add_property(p, props["SRC_X"], UnsignedRange(0));
        req.add_property(p, props["SRC_Y"], UnsignedRange(0));
        req.add_property(p, props["SRC_W"], UnsignedRange((w as u64) << 16));
        req.add_property(p, props["SRC_H"], UnsignedRange((h as u64) << 16));
        req.add_property(p, props["CRTC_X"], SignedRange(0));
        req.add_property(p, props["CRTC_Y"], SignedRange(0));
        req.add_property(p, props["CRTC_W"], UnsignedRange(w as u64));
        req.add_property(p, props["CRTC_H"], UnsignedRange(h as u64));
    }
}

/// Thin RAII wrapper over libdrm's `drmModeAtomicReq`, loaded via `dlopen("libdrm.so.2")` so
/// cross-builds need no extra `-ldrm` link dependency. Lets libmpv (`MPV_RENDER_PARAM_DRM_DISPLAY_V2`)
/// add hardware video-plane properties to the same atomic commit that flips our UI plane.
#[allow(dead_code)]
pub struct RawAtomicReq {
    ptr: *mut std::ffi::c_void,
    lib: &'static LibDrm,
}

#[allow(dead_code)]
struct LibDrm {
    alloc: unsafe extern "C" fn() -> *mut std::ffi::c_void,
    free: unsafe extern "C" fn(*mut std::ffi::c_void),
    add_prop: unsafe extern "C" fn(*mut std::ffi::c_void, u32, u32, u64) -> std::os::raw::c_int,
    commit: unsafe extern "C" fn(
        std::os::raw::c_int,
        *mut std::ffi::c_void,
        u32,
        *mut std::ffi::c_void,
    ) -> std::os::raw::c_int,
}

#[allow(dead_code)]
fn libdrm() -> Option<&'static LibDrm> {
    static LIB: std::sync::OnceLock<Option<LibDrm>> = std::sync::OnceLock::new();
    LIB.get_or_init(|| unsafe {
        let mut h = libc::dlopen(c"libdrm.so.2".as_ptr(), libc::RTLD_NOW | libc::RTLD_NOLOAD);
        if h.is_null() {
            h = libc::dlopen(c"libdrm.so.2".as_ptr(), libc::RTLD_NOW);
        }
        if h.is_null() {
            return None;
        }
        let alloc = libc::dlsym(h, c"drmModeAtomicAlloc".as_ptr());
        let free = libc::dlsym(h, c"drmModeAtomicFree".as_ptr());
        let add_prop = libc::dlsym(h, c"drmModeAtomicAddProperty".as_ptr());
        let commit = libc::dlsym(h, c"drmModeAtomicCommit".as_ptr());
        if alloc.is_null() || free.is_null() || add_prop.is_null() || commit.is_null() {
            return None;
        }
        Some(LibDrm {
            alloc: std::mem::transmute(alloc),
            free: std::mem::transmute(free),
            add_prop: std::mem::transmute(add_prop),
            commit: std::mem::transmute(commit),
        })
    })
    .as_ref()
}

#[allow(dead_code)]
impl RawAtomicReq {
    pub fn new() -> Option<RawAtomicReq> {
        let lib = libdrm()?;
        let ptr = unsafe { (lib.alloc)() };
        if ptr.is_null() {
            None
        } else {
            Some(RawAtomicReq { ptr, lib })
        }
    }

    pub fn as_ptr(&self) -> *mut std::ffi::c_void {
        self.ptr
    }

    pub fn add_property(&self, object_id: u32, property_id: u32, value: u64) {
        unsafe {
            (self.lib.add_prop)(self.ptr, object_id, property_id, value);
        }
    }

    pub fn commit(&self, fd: i32, flags: u32) -> std::io::Result<()> {
        let r = unsafe { (self.lib.commit)(fd, self.ptr, flags, std::ptr::null_mut()) };
        if r == 0 {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(-r))
        }
    }
}

impl Drop for RawAtomicReq {
    fn drop(&mut self) {
        unsafe { (self.lib.free)(self.ptr) }
    }
}

fn choose(modes: &[Mode]) -> Option<Mode> {
    let summaries: Vec<ModeSummary> = modes.iter().map(ModeSummary::of).collect();
    pick_mode(&summaries).map(|i| modes[i])
}

fn sysfs_name(card_name: &str, info: &connector::Info) -> String {
    format!(
        "{card_name}-{}-{}",
        info.interface().as_str(),
        info.interface_id()
    )
}

/// Forced connector probe. As DRM master this re-runs detect and re-reads the EDID, the
/// same as `echo detect > /sys/class/drm/card0-HDMI-A-1/status`; that matters because
/// the boot-time EDID read fails behind the soundbar and leaves only fallback modes up to
/// 1024x768. If 1080p still is not listed, retry a few times, also through sysfs when
/// running as root.
fn probe_connector(
    card: &Card,
    card_name: &str,
    h: connector::Handle,
    retries: u32,
) -> Result<connector::Info, String> {
    let mut info = card
        .get_connector(h, true)
        .map_err(|e| format!("connector probe: {e}"))?;
    for attempt in 0..retries {
        let summaries: Vec<ModeSummary> = info.modes().iter().map(ModeSummary::of).collect();
        if info.state() != connector::State::Connected || has_1080p(&summaries) {
            break;
        }
        eprintln!(
            "ember: {} lists no 1080p mode, reprobing ({})",
            sysfs_name(card_name, &info),
            attempt + 1
        );
        let status = format!("/sys/class/drm/{}/status", sysfs_name(card_name, &info));
        let _ = std::fs::write(status, "detect");
        std::thread::sleep(Duration::from_millis(300));
        info = card
            .get_connector(h, true)
            .map_err(|e| format!("connector probe: {e}"))?;
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(w: u16, h: u16, hz: f32, interlaced: bool, preferred: bool) -> ModeSummary {
        ModeSummary {
            w,
            h,
            refresh_mhz: (hz * 1000.0) as u32,
            interlaced,
            preferred,
        }
    }

    #[test]
    fn prefers_progressive_1080p_at_exactly_60() {
        // The projector's list, in kernel order (59.94 and 1080i come right after 60).
        let modes = [
            m(1920, 1080, 59.94, false, false),
            m(1920, 1080, 60.0, true, false),
            m(1920, 1080, 60.0, false, true),
            m(1920, 1080, 50.0, false, false),
            m(1280, 720, 60.0, false, false),
        ];
        assert_eq!(pick_mode(&modes), Some(2));
    }

    #[test]
    fn falls_back_to_preferred_then_progressive() {
        // The failed-EDID fallback list: nothing at 1080p.
        let modes = [
            m(800, 600, 60.0, false, false),
            m(1024, 768, 60.0, false, true),
        ];
        assert_eq!(pick_mode(&modes), Some(1));
        let modes = [
            m(1920, 1080, 60.0, true, true),
            m(1280, 720, 60.0, false, false),
        ];
        assert_eq!(pick_mode(&modes), Some(1));
        assert_eq!(pick_mode(&[]), None);
    }

    /// sun4i-drm on the H6 as probed on the dev Pi.
    fn h6_planes() -> Vec<PlaneSummary> {
        let p = |id, kind, yuv, z| PlaneSummary {
            id,
            kind,
            argb: true,
            yuv,
            zpos: Some(z),
        };
        vec![
            p(33, Kind::Overlay, true, 0),
            p(39, Kind::Primary, false, 1),
            p(43, Kind::Overlay, false, 2),
            p(47, Kind::Overlay, false, 3),
        ]
    }

    #[test]
    fn ui_goes_on_lowest_rgb_overlay_above_primary() {
        let planes = h6_planes();
        assert_eq!(planes[pick_plane(&planes, None).unwrap()].id, 43);
    }

    #[test]
    fn forced_plane_must_exist_and_take_argb() {
        let mut planes = h6_planes();
        assert_eq!(planes[pick_plane(&planes, Some(33)).unwrap()].id, 33);
        assert_eq!(pick_plane(&planes, Some(99)), None);
        planes[3].argb = false;
        assert_eq!(pick_plane(&planes, Some(47)), None);
    }

    #[test]
    fn without_zpos_any_rgb_overlay_then_primary() {
        let planes = [
            PlaneSummary {
                id: 1,
                kind: Kind::Primary,
                argb: true,
                yuv: false,
                zpos: None,
            },
            PlaneSummary {
                id: 2,
                kind: Kind::Overlay,
                argb: true,
                yuv: true,
                zpos: None,
            },
        ];
        assert_eq!(
            pick_plane(&planes, None),
            Some(1),
            "only a YUV overlay: still usable"
        );
        assert_eq!(
            pick_plane(&planes[..1], None),
            Some(0),
            "primary as a last resort"
        );
    }
}
