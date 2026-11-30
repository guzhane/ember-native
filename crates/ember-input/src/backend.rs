//! The input thread: one `poll` over the stop eventfd, inotify on /dev/input, the CEC adapter and
//! every open remote node. Single-threaded, so `on_key` needs no locking.

use crate::cec::Cec;
use crate::evdev::{self, Device, Filter, Kind};
use crate::{keymap, Config, Volume};
use ember_core::input::Key;
use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const INPUT_DIR: &str = "/dev/input";

/// Wake reasons, set in [`Handle::flags`] before the eventfd is written.
const FLAG_STOP: u32 = 1;
const FLAG_ANNOUNCE: u32 = 2;
const FLAG_STANDBY: u32 = 4;
const FLAG_WAKE: u32 = 8;
const FLAG_VOLUME: u32 = 16;
const FLAG_POWER_QUERY: u32 = 32;

/// [`Handle::audio_system`] encoding in an `AtomicU8` (same values as the power state).
const AUDIO_UNKNOWN: u8 = 0;
const AUDIO_ABSENT: u8 = 1;
const AUDIO_PRESENT: u8 = 2;
/// [`Handle::audio_volume`] in an `AtomicU8`: volume | 0x80 when muted; this when unknown.
const AUDIO_LEVEL_UNKNOWN: u8 = 0xff;

/// [`Handle::display_power`] encoding in an `AtomicU8`.
const POWER_UNKNOWN: u8 = 0;
const POWER_OFF: u8 = 1;
const POWER_ON: u8 = 2;

/// First retry after the CEC adapter fails, doubling up to [`CEC_RETRY_MAX`]. A node that is
/// simply missing is not polled at all: its parent directory is watched instead.
const CEC_RETRY_MIN: Duration = Duration::from_secs(1);
const CEC_RETRY_MAX: Duration = Duration::from_secs(60);
/// An adapter that stayed up this long resets the backoff.
const CEC_HEALTHY: Duration = Duration::from_secs(60);
/// A remote node whose read failed but which still exists (a USB reset that keeps the node) is
/// reopened after these delays; if it is really gone, inotify reports it anyway.
const DEVICE_RETRY: [Duration; 4] = [
    Duration::from_millis(200),
    Duration::from_millis(500),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

const POLL_ERR: i16 = libc::POLLERR | libc::POLLHUP | libc::POLLNVAL;

pub struct Handle {
    wake: OwnedFd,
    flags: Arc<AtomicU32>,
    #[cfg_attr(not(test), allow(dead_code))]
    stats: Arc<Stats>,
    power: Arc<AtomicU8>,
    audio: Arc<AtomicU8>,
    audio_level: Arc<AtomicU8>,
    /// Volume requests for the thread (a queue: flags would coalesce two quick taps).
    volume: Arc<Mutex<Vec<Volume>>>,
    thread: JoinHandle<()>,
}

/// Counters for tests: a spinning loop or a CEC retry storm shows up here.
#[derive(Default)]
pub struct Stats {
    pub loops: AtomicUsize,
    pub cec_opens: AtomicUsize,
}

impl Handle {
    pub fn spawn(config: Config, on_key: Box<dyn FnMut(Key) + Send>) -> io::Result<Handle> {
        let wake = eventfd()?;
        let wake_raw = wake.as_raw_fd();
        let flags = Arc::new(AtomicU32::new(0));
        let f = flags.clone();
        let stats = Arc::new(Stats::default());
        let st = stats.clone();
        let power = Arc::new(AtomicU8::new(POWER_UNKNOWN));
        let pw = power.clone();
        let audio = Arc::new(AtomicU8::new(AUDIO_ABSENT)); // until a logical address is claimed
        let au = audio.clone();
        let audio_level = Arc::new(AtomicU8::new(AUDIO_LEVEL_UNKNOWN));
        let al = audio_level.clone();
        let volume: Arc<Mutex<Vec<Volume>>> = Arc::default();
        let vq = volume.clone();
        let thread = std::thread::Builder::new()
            .name("ember-input".into())
            .spawn(move || {
                let mut b = Backend::new(config, on_key, st);
                b.power = pw;
                b.audio = au;
                b.audio_level = al;
                b.volume = vq;
                b.run(wake_raw, &f)
            })?;
        Ok(Handle {
            wake,
            flags,
            stats,
            power,
            audio,
            audio_level,
            volume,
            thread,
        })
    }

    fn signal(&self, flag: u32) {
        self.flags.fetch_or(flag, Ordering::SeqCst);
        let one: u64 = 1;
        // SAFETY: writing 8 bytes to an eventfd we own.
        unsafe { libc::write(self.wake.as_raw_fd(), (&one as *const u64).cast(), 8) };
    }

    #[cfg(test)]
    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    pub fn announce_active_source(&self) {
        self.signal(FLAG_ANNOUNCE);
    }

    pub fn display_standby(&self) {
        self.signal(FLAG_STANDBY);
    }

    pub fn display_wake(&self) {
        self.signal(FLAG_WAKE);
    }

    pub fn query_display_power(&self) {
        self.signal(FLAG_POWER_QUERY);
    }

    pub fn display_power(&self) -> Option<bool> {
        match self.power.load(Ordering::Relaxed) {
            POWER_ON => Some(true),
            POWER_OFF => Some(false),
            _ => None,
        }
    }

    pub fn volume(&self, v: Volume) {
        self.volume
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(v);
        self.signal(FLAG_VOLUME);
    }

    pub fn audio_system(&self) -> Option<bool> {
        match self.audio.load(Ordering::Relaxed) {
            AUDIO_PRESENT => Some(true),
            AUDIO_ABSENT => Some(false),
            _ => None,
        }
    }

    pub fn audio_volume(&self) -> Option<(u8, bool)> {
        match self.audio_level.load(Ordering::Relaxed) {
            AUDIO_LEVEL_UNKNOWN => None,
            b => Some((b & 0x7f, b & 0x80 != 0)),
        }
    }

    pub fn stop(self) {
        self.signal(FLAG_STOP);
        let _ = self.thread.join();
        // `wake` closes after the thread is gone, so it never polls a closed fd.
    }
}

struct Backend {
    filter: Filter,
    grab: bool,
    devices: Vec<Device>,
    /// Nodes to reopen after a read error: (path, when, attempts used).
    retries: Vec<(PathBuf, Instant, usize)>,
    cec: Option<Cec>,
    cec_path: Option<PathBuf>,
    osd_name: String,
    /// Whether any CEC open has succeeded: later opens are reconnects and don't announce.
    cec_started: bool,
    cec_opened_at: Option<Instant>,
    cec_retry_at: Option<Instant>,
    cec_backoff: Duration,
    cec_last_error: String,
    /// The app asked to announce while no adapter was open.
    announce_pending: bool,
    inotify: Option<OwnedFd>,
    input_wd: i32,
    /// Watch on the CEC node's parent directory, or -1. Only held while the adapter is not
    /// open: `/dev` sees ~10 events per USB reset of the remote dongle (every ~1.5 s), which
    /// would otherwise wake us ~7 times a second for nothing. An open adapter's removal shows
    /// up as POLLERR/POLLHUP on its fd instead.
    cec_wd: i32,
    on_key: Box<dyn FnMut(Key) + Send>,
    events: Vec<(u16, i32)>,
    stats: Arc<Stats>,
    /// Mirror of the adapter's last known display power state for [`Handle::display_power`].
    power: Arc<AtomicU8>,
    audio: Arc<AtomicU8>,
    audio_level: Arc<AtomicU8>,
    volume: Arc<Mutex<Vec<Volume>>>,
}

impl Backend {
    fn new(config: Config, on_key: Box<dyn FnMut(Key) + Send>, stats: Arc<Stats>) -> Backend {
        let inotify = inotify_init()
            .map_err(|e| eprintln!("ember-input: no hotplug (inotify: {e})"))
            .ok();
        let mut input_wd = -1;
        if let Some(fd) = &inotify {
            match add_watch(fd, Path::new(INPUT_DIR)) {
                Ok(wd) => input_wd = wd,
                Err(e) => eprintln!("ember-input: no hotplug ({INPUT_DIR}: {e})"),
            }
        }
        let mut b = Backend {
            filter: Filter {
                any_keyboard: config.any_keyboard,
            },
            grab: config.grab,
            devices: Vec::new(),
            retries: Vec::new(),
            cec: None,
            cec_path: config.cec_device,
            osd_name: config.osd_name,
            cec_started: false,
            cec_opened_at: None,
            cec_retry_at: None,
            cec_backoff: CEC_RETRY_MIN,
            cec_last_error: String::new(),
            announce_pending: false,
            inotify,
            input_wd,
            cec_wd: -1,
            on_key,
            events: Vec::new(),
            stats,
            power: Arc::new(AtomicU8::new(POWER_UNKNOWN)),
            audio: Arc::new(AtomicU8::new(AUDIO_UNKNOWN)),
            audio_level: Arc::new(AtomicU8::new(AUDIO_LEVEL_UNKNOWN)),
            volume: Arc::default(),
        };
        b.try_open_cec(Instant::now());
        // Watch first, then scan, so a node created in between isn't missed.
        if let Ok(dir) = std::fs::read_dir(INPUT_DIR) {
            let mut paths: Vec<PathBuf> = dir
                .flatten()
                .filter(|e| e.file_name().to_str().is_some_and(evdev::is_event_node))
                .map(|e| e.path())
                .collect();
            paths.sort();
            for p in paths {
                b.try_open(&p);
            }
        }
        if b.devices.is_empty() {
            eprintln!("ember-input: no remote found yet; waiting for hotplug");
        }
        b
    }

    /// Open (or reopen) the CEC adapter. Missing node: wait for inotify. Permission: wait for
    /// IN_ATTRIB. Anything else: retry on a doubling timer.
    fn try_open_cec(&mut self, now: Instant) {
        if self.cec.is_some() {
            return;
        }
        let Some(path) = self.cec_path.clone() else {
            return;
        };
        self.cec_retry_at = None;
        self.stats.cec_opens.fetch_add(1, Ordering::Relaxed);
        match Cec::open(&path, &self.osd_name, !self.cec_started) {
            Ok(mut c) => {
                if self.cec_started {
                    eprintln!("ember-input: cec: {} reopened", path.display());
                }
                self.cec_started = true;
                self.cec_opened_at = Some(now);
                self.cec_last_error.clear();
                self.set_cec_watch(false);
                if std::mem::take(&mut self.announce_pending) {
                    c.request_announce(now);
                }
                self.cec = Some(c);
            }
            Err(e) => {
                let msg = e.to_string();
                if msg != self.cec_last_error {
                    eprintln!("ember-input: cec: {}: {msg}", path.display());
                    self.cec_last_error = msg;
                }
                // Watch, then check the node: one created between the failed open and the
                // watch would otherwise be missed.
                self.set_cec_watch(true);
                let wait_for_inotify = self.cec_wd >= 0
                    && !path.exists()
                    && matches!(
                        e.raw_os_error(),
                        Some(
                            libc::ENOENT | libc::ENODEV | libc::ENXIO | libc::EACCES | libc::EPERM
                        )
                    );
                if !wait_for_inotify {
                    self.cec_retry_at = Some(now + self.cec_backoff);
                    self.cec_backoff = (self.cec_backoff * 2).min(CEC_RETRY_MAX);
                }
            }
        }
    }

    /// The adapter reported an error or its node went away: close it, and retry later (the
    /// timer, or inotify when the node reappears).
    fn drop_cec(&mut self, why: &str, now: Instant) {
        if self.cec.take().is_none() {
            return;
        }
        eprintln!("ember-input: cec: adapter {why}; closed, will reopen");
        self.set_cec_watch(true);
        if self
            .cec_opened_at
            .is_some_and(|t| now.duration_since(t) >= CEC_HEALTHY)
        {
            self.cec_backoff = CEC_RETRY_MIN;
        }
        self.cec_retry_at = Some(now + self.cec_backoff);
        self.cec_backoff = (self.cec_backoff * 2).min(CEC_RETRY_MAX);
    }

    /// Add or remove the inotify watch on the CEC node's directory.
    fn set_cec_watch(&mut self, on: bool) {
        let Some(fd) = self.inotify.as_ref() else {
            return;
        };
        if on && self.cec_wd < 0 {
            let Some(dir) = self.cec_path.as_deref().and_then(Path::parent) else {
                return;
            };
            match add_watch(fd, dir) {
                Ok(wd) => self.cec_wd = wd,
                Err(e) => eprintln!("ember-input: no CEC hotplug ({}: {e})", dir.display()),
            }
        } else if !on && self.cec_wd >= 0 {
            // SAFETY: plain syscall on our inotify fd. The kernel queues IN_IGNORED for the
            // old wd, which matches no name below.
            unsafe { libc::inotify_rm_watch(fd.as_raw_fd(), self.cec_wd) };
            self.cec_wd = -1;
        }
    }

    fn try_open(&mut self, path: &Path) -> bool {
        if self.devices.iter().any(|d| d.path == path) {
            return true;
        }
        match Device::open(path, self.filter, self.grab) {
            Ok(Some(d)) => {
                let kind = match d.kind {
                    Kind::AirMouse => "air-mouse",
                    Kind::Cec => "TV remote (CEC)",
                    Kind::Keyboard => "keyboard",
                };
                let how = if self.grab { "grabbed" } else { "opened" };
                eprintln!(
                    "ember-input: {how} {} \"{}\" ({kind})",
                    path.display(),
                    d.name
                );
                self.retries.retain(|(p, _, _)| p != path);
                self.devices.push(d);
                true
            }
            Ok(None) => false,
            // EACCES/ENOENT are expected: udev hasn't fixed permissions yet (we retry on
            // IN_ATTRIB), or a desktop user isn't in the input group.
            Err(e)
                if matches!(
                    e.raw_os_error(),
                    Some(libc::EACCES | libc::ENOENT | libc::EPERM | libc::ENODEV)
                ) =>
            {
                false
            }
            Err(e) => {
                eprintln!("ember-input: {}: {e}", path.display());
                false
            }
        }
    }

    fn remove(&mut self, path: &Path, why: &str) {
        if let Some(i) = self.devices.iter().position(|d| d.path == path) {
            let d = self.devices.remove(i);
            eprintln!(
                "ember-input: released {} \"{}\" ({why})",
                path.display(),
                d.name
            );
        }
    }

    /// Earliest timer: CEC resend or reopen, or a device retry.
    fn next_deadline(&self) -> Option<Instant> {
        let cec = self.cec.as_ref().and_then(|c| c.deadline());
        let retry = self.retries.iter().map(|r| r.1).min();
        [cec, self.cec_retry_at, retry].into_iter().flatten().min()
    }

    fn run(mut self, wake: RawFd, flags: &AtomicU32) {
        let mut fds: Vec<libc::pollfd> = Vec::new();
        let mut polled: Vec<PathBuf> = Vec::new();
        loop {
            fds.clear();
            let pfd = |fd: RawFd, events| libc::pollfd {
                fd,
                events,
                revents: 0,
            };
            fds.push(pfd(wake, libc::POLLIN));
            fds.push(pfd(
                self.inotify.as_ref().map_or(-1, |f| f.as_raw_fd()),
                libc::POLLIN,
            ));
            fds.push(pfd(
                self.cec.as_ref().map_or(-1, |c| c.fd.as_raw_fd()),
                libc::POLLIN | libc::POLLPRI,
            ));
            fds.extend(
                self.devices
                    .iter()
                    .map(|d| pfd(d.fd.as_raw_fd(), libc::POLLIN)),
            );
            polled.clear();
            polled.extend(self.devices.iter().map(|d| d.path.clone()));
            // Sleep forever unless a timer is pending.
            let timeout = self.next_deadline().map_or(-1, |t| {
                let ms = t.saturating_duration_since(Instant::now()).as_millis();
                ms.min(i32::MAX as u128 - 1) as i32 + 1
            });
            // SAFETY: fds is a valid array of pollfd; negative fds are ignored by poll.
            let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
            if n < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                eprintln!("ember-input: poll: {e}");
                return;
            }
            self.stats.loops.fetch_add(1, Ordering::Relaxed);
            let now = Instant::now();
            if fds[0].revents != 0 {
                drain_eventfd(wake);
                let f = flags.swap(0, Ordering::SeqCst);
                if f & FLAG_STOP != 0 {
                    return;
                }
                if f & FLAG_ANNOUNCE != 0 {
                    match self.cec.as_mut() {
                        Some(c) => c.request_announce(now),
                        None => self.announce_pending = true,
                    }
                }
                if f & FLAG_VOLUME != 0 {
                    let vs =
                        std::mem::take(&mut *self.volume.lock().unwrap_or_else(|e| e.into_inner()));
                    match self.cec.as_mut() {
                        Some(c) => vs.into_iter().for_each(|v| c.volume(v, now)),
                        None => eprintln!("ember-input: cec: volume: no adapter; ignored"),
                    }
                }
                if f & FLAG_POWER_QUERY != 0 {
                    if let Some(c) = self.cec.as_mut() {
                        c.query_display_power(now);
                    }
                }
                if f & (FLAG_STANDBY | FLAG_WAKE) != 0 {
                    match self.cec.as_mut() {
                        Some(c) => {
                            if f & FLAG_STANDBY != 0 {
                                c.display_standby(now);
                            }
                            if f & FLAG_WAKE != 0 {
                                c.display_wake(now);
                            }
                        }
                        None => eprintln!("ember-input: cec: display power: no adapter; ignored"),
                    }
                }
            }
            // Keys first, before hotplug can remove or replace a node: a key that arrived just
            // before a USB re-enumeration is still delivered.
            for (i, path) in polled.iter().enumerate() {
                let r = fds[3 + i].revents;
                if r == 0 {
                    continue;
                }
                self.read_device(path, now);
                if r & POLL_ERR != 0 && self.devices.iter().any(|d| &d.path == path) {
                    self.remove(path, "device error");
                    self.schedule_retry(path, now);
                }
            }
            let r = fds[2].revents;
            if r & POLL_ERR != 0 {
                self.drop_cec("error", now);
            } else if let Some(cec) = self.cec.as_mut() {
                if r & libc::POLLPRI != 0 {
                    cec.handle_events();
                }
                if r & libc::POLLIN != 0 {
                    cec.handle_messages();
                }
            }
            if let Some(cec) = self.cec.as_mut() {
                cec.tick(now);
            }
            let r = fds[1].revents;
            if r & POLL_ERR != 0 {
                eprintln!("ember-input: inotify failed; hotplug off");
                self.inotify = None;
                self.input_wd = -1;
                self.cec_wd = -1;
            } else if r != 0 {
                self.hotplug(now);
            }
            if self.cec_retry_at.is_some_and(|t| t <= now) {
                self.try_open_cec(now);
            }
            self.run_retries(now);
            if self.cec.is_none() {
                self.audio.store(AUDIO_ABSENT, Ordering::Relaxed);
            }
            if let Some(cec) = &self.cec {
                let p = match cec.display_power() {
                    Some(true) => POWER_ON,
                    Some(false) => POWER_OFF,
                    None => POWER_UNKNOWN,
                };
                self.power.store(p, Ordering::Relaxed);
                let a = match cec.audio_system() {
                    Some(true) => AUDIO_PRESENT,
                    Some(false) => AUDIO_ABSENT,
                    None => AUDIO_UNKNOWN,
                };
                self.audio.store(a, Ordering::Relaxed);
                let l = cec
                    .audio_status()
                    .map_or(AUDIO_LEVEL_UNKNOWN, |(v, m)| v | if m { 0x80 } else { 0 });
                self.audio_level.store(l, Ordering::Relaxed);
            }
        }
    }

    /// Read whatever a node has queued and forward the keys. A read error removes the node,
    /// and schedules a reopen if the node still exists.
    fn read_device(&mut self, path: &Path, now: Instant) {
        let Some(dev) = self.devices.iter().find(|d| d.path == path) else {
            return;
        };
        self.events.clear();
        let res = dev.read_keys(&mut self.events);
        let mut any = false;
        for &(code, value) in &self.events {
            if let Some(key) = keymap::translate(code, value) {
                // Volume and power keys are not "show me Ember": no Active Source for them.
                any |= !matches!(
                    key,
                    Key::VolumeUp | Key::VolumeDown | Key::Mute | Key::Power
                );
                (self.on_key)(key);
            }
        }
        if any {
            if let Some(cec) = self.cec.as_mut() {
                cec.user_activity(now);
            }
        }
        if let Err(e) = res {
            let why = if e.raw_os_error() == Some(libc::ENODEV) {
                "unplugged".to_string()
            } else {
                e.to_string()
            };
            self.remove(path, &why);
            self.schedule_retry(path, now);
        }
    }

    fn schedule_retry(&mut self, path: &Path, now: Instant) {
        if !path.exists() || self.retries.iter().any(|(p, _, _)| p == path) {
            return;
        }
        self.retries
            .push((path.to_path_buf(), now + DEVICE_RETRY[0], 1));
    }

    fn run_retries(&mut self, now: Instant) {
        let due: Vec<(PathBuf, usize)> = self
            .retries
            .iter()
            .filter(|r| r.1 <= now)
            .map(|r| (r.0.clone(), r.2))
            .collect();
        self.retries.retain(|r| r.1 > now);
        for (path, attempt) in due {
            if !path.exists() || self.try_open(&path) {
                continue;
            }
            if let Some(delay) = DEVICE_RETRY.get(attempt) {
                self.retries.push((path, now + *delay, attempt + 1));
            }
        }
    }

    fn hotplug(&mut self, now: Instant) {
        let Some(fd) = self.inotify.as_ref().map(|f| f.as_raw_fd()) else {
            return;
        };
        let cec_name = self
            .cec_path
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .map(str::to_owned);
        let mut buf = [0u8; 4096];
        loop {
            // SAFETY: reading into a local buffer.
            let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                return;
            }
            for (wd, mask, name) in parse_inotify(&buf[..n as usize]) {
                if wd == self.cec_wd && cec_name.as_deref() == Some(name.as_str()) {
                    if mask & libc::IN_DELETE != 0 {
                        self.drop_cec("removed", now);
                    } else if self.cec.is_none() {
                        // Created, or udev fixed its permissions.
                        self.try_open_cec(now);
                    }
                    continue;
                }
                if wd != self.input_wd || !evdev::is_event_node(&name) {
                    continue;
                }
                let path = Path::new(INPUT_DIR).join(&name);
                if mask & libc::IN_DELETE != 0 {
                    // Deliver anything still queued on the old node first.
                    self.read_device(&path, now);
                    self.remove(&path, "removed");
                    self.retries.retain(|(p, _, _)| p != &path);
                } else if mask & libc::IN_CREATE != 0 {
                    // A fast unplug/replug can reuse the name while we still hold the old node.
                    self.read_device(&path, now);
                    self.remove(&path, "replaced");
                    self.try_open(&path);
                } else if mask & libc::IN_ATTRIB != 0 {
                    // Cheap when we already hold it (a lookup); udev fixing permissions
                    // otherwise.
                    self.try_open(&path);
                }
            }
        }
    }
}

/// Split an inotify read buffer into `(wd, mask, name)` records.
fn parse_inotify(buf: &[u8]) -> Vec<(i32, u32, String)> {
    const HDR: usize = 16; // struct inotify_event: wd, mask, cookie, len
    let mut out = Vec::new();
    let mut off = 0;
    while off + HDR <= buf.len() {
        let word = |i: usize| u32::from_ne_bytes(buf[off + i..off + i + 4].try_into().unwrap());
        let (wd, mask, len) = (word(0) as i32, word(4), word(12) as usize);
        let name = buf.get(off + HDR..off + HDR + len).unwrap_or(&[]);
        let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        out.push((wd, mask, String::from_utf8_lossy(&name[..end]).into_owned()));
        off += HDR + len;
    }
    out
}

fn eventfd() -> io::Result<OwnedFd> {
    // SAFETY: plain syscall; on success we own the returned fd.
    let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is a fresh descriptor nobody else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn drain_eventfd(fd: RawFd) {
    let mut v: u64 = 0;
    // SAFETY: reading 8 bytes from a non-blocking eventfd into a local.
    unsafe { libc::read(fd, (&mut v as *mut u64).cast(), 8) };
}

fn inotify_init() -> io::Result<OwnedFd> {
    // SAFETY: plain syscall; on success we own the returned fd.
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is a fresh descriptor nobody else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Watch `dir` for nodes appearing, changing permissions or disappearing.
fn add_watch(fd: &OwnedFd, dir: &Path) -> io::Result<i32> {
    let c = CString::new(dir.as_os_str().as_encoded_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: valid fd and NUL-terminated path.
    let wd = unsafe {
        libc::inotify_add_watch(
            fd.as_raw_fd(),
            c.as_ptr(),
            libc::IN_CREATE | libc::IN_ATTRIB | libc::IN_DELETE,
        )
    };
    if wd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(wd)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(mask: u32, name: &str, pad_to: usize) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&1i32.to_ne_bytes());
        v.extend_from_slice(&mask.to_ne_bytes());
        v.extend_from_slice(&0u32.to_ne_bytes());
        v.extend_from_slice(&(pad_to as u32).to_ne_bytes());
        let mut n = name.as_bytes().to_vec();
        n.resize(pad_to, 0);
        v.extend(n);
        v
    }

    #[test]
    fn parses_inotify_records() {
        let mut buf = record(libc::IN_CREATE, "event8", 16);
        buf.extend(record(libc::IN_ATTRIB, "event8", 16));
        buf.extend(record(libc::IN_DELETE, "js0", 4));
        let r = parse_inotify(&buf);
        assert_eq!(
            r,
            vec![
                (1, libc::IN_CREATE, "event8".into()),
                (1, libc::IN_ATTRIB, "event8".into()),
                (1, libc::IN_DELETE, "js0".into())
            ]
        );
        assert!(parse_inotify(&buf[..10]).is_empty(), "truncated header");
    }

    fn wait_for(what: &str, f: impl Fn() -> bool) {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(5), "timed out: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn cec_node_hotplug_without_spinning() {
        let dir = std::env::temp_dir().join(format!("ember-input-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let node = dir.join("cec0");
        let _ = std::fs::remove_file(&node);
        let cfg = Config {
            cec_device: Some(node.clone()),
            grab: false,
            ..Config::default()
        };
        let h = Handle::spawn(cfg, Box::new(|_| {})).unwrap();
        let st = h.stats();
        // Missing node: one attempt, then sleep on inotify (no timer, no loop).
        wait_for("first open", || st.cec_opens.load(Ordering::SeqCst) == 1);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(st.cec_opens.load(Ordering::SeqCst), 1);
        let loops0 = st.loops.load(Ordering::SeqCst);
        assert!(loops0 <= 1, "loops {loops0}");
        // The node appears: opened at once. It is a plain file, so the CEC ioctls fail
        // (ENOTTY): that is retried on the backoff timer (1 s, then 2 s), not in a spin.
        std::fs::write(&node, b"").unwrap();
        wait_for("open on create", || {
            st.cec_opens.load(Ordering::SeqCst) >= 2
        });
        let t = Instant::now();
        wait_for("timer retry", || st.cec_opens.load(Ordering::SeqCst) >= 3);
        assert!(
            t.elapsed() >= Duration::from_millis(800),
            "{:?}",
            t.elapsed()
        );
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(st.cec_opens.load(Ordering::SeqCst), 3);
        let loops = st.loops.load(Ordering::SeqCst);
        assert!(loops < 15, "loop ran {loops} times");
        // An explicit announce request with no adapter open is just remembered.
        h.announce_active_source();
        std::thread::sleep(Duration::from_millis(50));
        assert!(st.loops.load(Ordering::SeqCst) < loops + 3);
        let _ = std::fs::remove_file(&node);
        let _ = std::fs::remove_dir(&dir);
        h.stop();
    }

    #[test]
    fn cec_fd_error_closes_and_reopens_without_spinning() {
        // An open adapter whose fd reports POLLHUP (a pipe with its writer closed stands in for
        // an unregistered adapter): it must be dropped, not polled in a loop, and reopened on
        // the backoff timer. The node path is missing, so the reopen fails and then waits on
        // inotify.
        let dir = std::env::temp_dir().join(format!("ember-input-hup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = Config {
            cec_device: Some(dir.join("cec0")),
            grab: false,
            ..Config::default()
        };
        let stats = Arc::new(Stats::default());
        let mut b = Backend::new(cfg, Box::new(|_| {}), stats.clone());
        assert_eq!(stats.cec_opens.load(Ordering::SeqCst), 1); // the missing node at start
        let mut p = [0; 2];
        // SAFETY: plain pipe(2) into a local array; we own both ends.
        assert_eq!(unsafe { libc::pipe2(p.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
        // SAFETY: fresh fds from pipe2.
        let (rd, wr) = unsafe { (OwnedFd::from_raw_fd(p[0]), OwnedFd::from_raw_fd(p[1])) };
        drop(wr);
        b.cec = Some(Cec::fake(rd));
        b.cec_started = true;
        b.set_cec_watch(false);
        let wake = eventfd().unwrap();
        let wake_raw = wake.as_raw_fd();
        let flags = Arc::new(AtomicU32::new(0));
        let f = flags.clone();
        let t = std::thread::spawn(move || b.run(wake_raw, &f));
        // Reopen attempt after CEC_RETRY_MIN (1 s), then quiet.
        wait_for("reopen", || stats.cec_opens.load(Ordering::SeqCst) >= 2);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(stats.cec_opens.load(Ordering::SeqCst), 2);
        let loops = stats.loops.load(Ordering::SeqCst);
        assert!(loops < 6, "loop ran {loops} times");
        flags.fetch_or(FLAG_STOP, Ordering::SeqCst);
        let one: u64 = 1;
        // SAFETY: writing 8 bytes to our eventfd.
        unsafe { libc::write(wake_raw, (&one as *const u64).cast(), 8) };
        t.join().unwrap();
        drop(wake);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn start_and_drop_without_devices() {
        // No /dev/input access needed: a desktop test run must start and stop cleanly.
        let cfg = Config {
            cec_device: None,
            grab: false,
            ..Config::default()
        };
        let input = crate::Input::start_with(cfg, |_| {}).unwrap();
        drop(input);
    }
}
