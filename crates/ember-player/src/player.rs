//! The `Player`: one libmpv core, its options, commands and event stream.
//!
//! Event-driven: libmpv calls a wakeup callback from its own threads whenever events are
//! queued. That callback only signals: it writes an eventfd (pollable from epoll/tokio) and runs
//! an optional app closure (e.g. a winit `EventLoopProxy::send_event`). The app then calls
//! [`Player::drain_events`] on its own thread. Nothing here polls or sleeps.
//!
//! UI-facing commands (pause, seek, track switch) are sent asynchronously so a busy core (a
//! network stream opening) can never stall the UI thread; failures come back as
//! [`Event::CommandFailed`].

use std::collections::{HashMap, VecDeque};
use std::ffi::CString;
use std::fmt;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::raw::{c_char, c_void};
use std::ptr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::ffi;
use crate::live::{Decision, LiveState, RestartPolicy};
use crate::mask::{mask_secrets, scrub};
use crate::node::{cstr, Node, RawNode};
use crate::options::{live_options, predict_audio_track, AudioOutput, Config, BUILTIN_SCRIPTS};
use crate::snapshot::{Fmt, Prop, Snapshot, OBSERVED};
use crate::tracks::{parse_track_list, TrackKind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// What was attempted (`loadfile`, `set aid`, an option name...).
    pub what: String,
    pub code: i32,
    pub message: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "mpv {}: {} ({})", self.what, self.message, self.code)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

fn check(code: i32, what: impl FnOnce() -> String) -> Result<()> {
    if code >= 0 {
        Ok(())
    } else {
        Err(Error {
            what: what(),
            code,
            message: ffi::error_string(code),
        })
    }
}

fn c(s: &str) -> CString {
    CString::new(s.replace('\0', "")).expect("NULs removed")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// Reached the end (for live streams: the server closed the stream).
    Eof,
    /// `stop`, or replaced by another `load`.
    Stop,
    Quit,
    /// Failed to open or a fatal demux/decode error; see `error`.
    Error,
    Redirect,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    StartFile,
    /// Headers read; track list and duration are known.
    FileLoaded,
    EndFile {
        reason: EndReason,
        /// mpv's message for `EndReason::Error`.
        error: Option<String>,
    },
    /// Playback (re)started after a load or seek: first frame/audio ready.
    PlaybackRestart,
    Seek,
    /// Nothing loaded any more.
    Idle,
    VideoReconfig,
    AudioReconfig,
    /// An observed property changed; [`Player::snapshot`] already holds the new value.
    PropertyChange(Prop),
    /// An async command failed. `what` is the command name, never its URL argument.
    CommandFailed {
        what: &'static str,
        error: String,
    },
    /// mpv log line at or above `Config::log_level`, credentials masked.
    Log {
        level: String,
        prefix: String,
        text: String,
    },
    /// A live stream ended and will be reloaded after `delay`.
    LiveRestart {
        attempt: u32,
        delay: Duration,
    },
    /// A live stream kept failing; the player is idle.
    LiveGaveUp,
    Shutdown,
}

/// What to play.
#[derive(Clone, Default)]
pub struct LoadRequest {
    pub url: String,
    /// Sent with every HTTP request for this file (Jellyfin `Authorization`, User-Agent...).
    /// Values may contain commas.
    pub http_headers: Vec<(String, String)>,
    /// Start position in seconds (resume).
    pub start: Option<f64>,
    /// Live TV: reconnect options and restart on EOF.
    pub live: bool,
    /// External subtitle files/URLs to add once the file loads.
    pub external_subs: Vec<String>,
    /// Preferred subtitle language (`slang`, e.g. `"en,eng"` or `"tr,tur"`). When set,
    /// subtitles in that language are selected automatically even if the audio matches.
    pub subtitle_lang: Option<String>,
}

impl LoadRequest {
    pub fn new(url: impl Into<String>) -> LoadRequest {
        LoadRequest {
            url: url.into(),
            ..Default::default()
        }
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.http_headers.push((name.into(), value.into()));
        self
    }

    pub fn start(mut self, secs: f64) -> Self {
        self.start = Some(secs);
        self
    }

    pub fn live(mut self) -> Self {
        self.live = true;
        self
    }

    pub fn external_sub(mut self, url: impl Into<String>) -> Self {
        self.external_subs.push(url.into());
        self
    }

    pub fn subtitle_lang(mut self, slang: impl Into<String>) -> Self {
        self.subtitle_lang = Some(slang.into());
        self
    }
}

/// Masks the URL and hides header values: a `LoadRequest` is safe to `{:?}`-log.
impl fmt::Debug for LoadRequest {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("LoadRequest")
            .field("url", &mask_secrets(&self.url))
            .field(
                "http_headers",
                &self
                    .http_headers
                    .iter()
                    .map(|(k, _)| format!("{k}: ***"))
                    .collect::<Vec<_>>(),
            )
            .field("start", &self.start)
            .field("live", &self.live)
            .field(
                "external_subs",
                &self
                    .external_subs
                    .iter()
                    .map(|s| mask_secrets(s))
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

type WakeFn = Box<dyn Fn() + Send + Sync>;

/// Shared with libmpv's wakeup callback; lives (boxed, fixed address) until the core is gone.
struct Wake {
    fd: OwnedFd,
    callback: Mutex<Option<WakeFn>>,
}

unsafe extern "C" fn on_wakeup(ctx: *mut c_void) {
    // SAFETY: ctx is the Box<Wake> owned by Core, which outlives mpv_terminate_destroy.
    let wake = &*(ctx as *const Wake);
    let one: u64 = 1;
    libc::write(wake.fd.as_raw_fd(), &one as *const u64 as *const c_void, 8);
    if let Ok(cb) = wake.callback.lock() {
        if let Some(cb) = cb.as_ref() {
            cb();
        }
    }
}

/// The mpv core. Shared (`Arc`) with a [`crate::RenderContext`] so the render context is always
/// freed before `mpv_terminate_destroy`, as libmpv requires.
pub(crate) struct Core {
    pub(crate) handle: *mut ffi::mpv_handle,
    wake: Box<Wake>,
}

// SAFETY: the libmpv client API is thread-safe for all functions we call through a shared
// reference; `mpv_wait_event` (not reentrant) is only called via `&mut Player`.
unsafe impl Send for Core {}
unsafe impl Sync for Core {}

impl Drop for Core {
    fn drop(&mut self) {
        // SAFETY: handle is valid; after this returns mpv never calls on_wakeup again, so
        // `wake` (dropped after this body) is no longer referenced.
        unsafe {
            ffi::mpv_set_wakeup_callback(self.handle, None, ptr::null_mut());
            ffi::mpv_terminate_destroy(self.handle);
        }
    }
}

const OP_BASE: u64 = 1000;
/// `reply_userdata` of our `on_preloaded` hook (hook events have their own id space).
const HOOK_PRELOADED: u64 = 1;

pub struct Player {
    pub(crate) core: Arc<Core>,
    config: Config,
    snapshot: Snapshot,
    /// Async request id → command name, for `CommandFailed`.
    pending: HashMap<u64, &'static str>,
    next_op: u64,
    current: Option<LoadRequest>,
    /// Playlist entry id of our latest load, from the loadfile reply: EndFiles of replaced
    /// files (even ones mpv never started) carry other ids and are ignored by the live policy.
    current_entry: Option<i64>,
    /// Request id of the latest loadfile, whose reply carries `playlist_entry_id`.
    latest_load_op: u64,
    live: LiveState,
    pub restart_policy: RestartPolicy,
    restart_due: Option<Instant>,
    /// Second events produced by one mpv event (EndFile → LiveRestart).
    queued: VecDeque<Event>,
    /// The `af` value last set (see [`Config::audio_filter`]).
    af: String,
}

impl Player {
    pub fn new(config: Config) -> Result<Player> {
        // SAFETY: plain constructor; null on OOM.
        let handle = unsafe { ffi::mpv_create() };
        if handle.is_null() {
            return Err(Error {
                what: "create".into(),
                code: -1,
                message: "mpv_create failed".into(),
            });
        }
        // SAFETY: eventfd with valid flags; we take ownership of the returned fd.
        let raw_fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if raw_fd < 0 {
            unsafe { ffi::mpv_terminate_destroy(handle) };
            let e = std::io::Error::last_os_error();
            return Err(Error {
                what: "eventfd".into(),
                code: -1,
                message: e.to_string(),
            });
        }
        let wake = Box::new(Wake {
            fd: unsafe { OwnedFd::from_raw_fd(raw_fd) },
            callback: Mutex::new(None),
        });
        let core = Arc::new(Core { handle, wake });
        // Installed before anything can queue an event: mpv only calls it when the queue goes
        // from drained to non-empty, so an event queued earlier would leave the app asleep.
        let wake_ptr = &*core.wake as *const Wake as *mut c_void;
        // SAFETY: wake_ptr stays valid until Core::drop unsets the callback.
        unsafe { ffi::mpv_set_wakeup_callback(handle, Some(on_wakeup), wake_ptr) };

        for (k, v) in config.options() {
            let (ck, cv) = (c(&k), c(&v));
            // SAFETY: valid handle and NUL-terminated strings for the duration of the call.
            let r = unsafe { ffi::mpv_set_option_string(handle, ck.as_ptr(), cv.as_ptr()) };
            let optional = BUILTIN_SCRIPTS.contains(&k.as_str()) || k == "clipboard-backends";
            if optional && r == ffi::MPV_ERROR_OPTION_NOT_FOUND {
                continue;
            }
            check(r, || format!("option {k}={v}"))?;
        }
        // SAFETY: valid, not yet initialized handle.
        check(unsafe { ffi::mpv_initialize(handle) }, || {
            "initialize".into()
        })?;
        let level = c(config.log_level);
        unsafe { ffi::mpv_request_log_messages(handle, level.as_ptr()) };
        for (i, (_, name, fmt)) in OBSERVED.iter().enumerate() {
            let format = match fmt {
                Fmt::Flag => ffi::MPV_FORMAT_FLAG,
                Fmt::Int => ffi::MPV_FORMAT_INT64,
                Fmt::Double => ffi::MPV_FORMAT_DOUBLE,
                Fmt::Str => ffi::MPV_FORMAT_STRING,
                Fmt::Node => ffi::MPV_FORMAT_NODE,
            };
            let cname = c(name);
            check(
                unsafe { ffi::mpv_observe_property(handle, i as u64 + 1, cname.as_ptr(), format) },
                || format!("observe {name}"),
            )?;
        }
        if config.reencode_multichannel() {
            // Choose `af` per audio track before its decoder starts (see `preloaded_audio`).
            let name = c("on_preloaded");
            // SAFETY: valid handle and NUL-terminated name.
            check(
                unsafe { ffi::mpv_hook_add(handle, HOOK_PRELOADED, name.as_ptr(), 0) },
                || "hook on_preloaded".into(),
            )?;
        }
        let af = config.audio_filter(config.audio, None).to_string();

        Ok(Player {
            core,
            config,
            snapshot: Snapshot {
                idle: true,
                ..Default::default()
            },
            pending: HashMap::new(),
            next_op: OP_BASE,
            current: None,
            current_entry: None,
            latest_load_op: 0,
            live: LiveState::default(),
            restart_policy: RestartPolicy::default(),
            restart_due: None,
            queued: VecDeque::new(),
            af,
        })
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Readable (eventfd) whenever mpv has queued events; poll it, then call
    /// [`Player::drain_events`].
    pub fn wakeup_fd(&self) -> BorrowedFd<'_> {
        self.core.wake.fd.as_fd()
    }

    /// Also run `f` on every wakeup (from an mpv thread). It must only signal the app's loop,
    /// never call back into the player. Replaces any previous callback.
    ///
    /// Runs `f` once right away: events may already be queued, and mpv signals only when the
    /// queue goes from drained to non-empty.
    pub fn set_wakeup_callback(&self, f: impl Fn() + Send + Sync + 'static) {
        f();
        *self
            .core
            .wake
            .callback
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Box::new(f));
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    /// The request currently playing (or last played).
    pub fn current(&self) -> Option<&LoadRequest> {
        self.current.as_ref()
    }

    // --- loading ---

    pub fn load(&mut self, req: LoadRequest) -> Result<()> {
        self.live.reset();
        self.restart_due = None;
        self.start_load(&req)?;
        self.current = Some(req);
        Ok(())
    }

    fn start_load(&mut self, req: &LoadRequest) -> Result<()> {
        // Headers as a node array: no comma escaping, values like `MediaBrowser Client="x", ...`
        // pass through intact. Set (or cleared) on every load since the option is global.
        let headers = Node::Array(
            req.http_headers
                .iter()
                .map(|(k, v)| Node::String(format!("{k}: {v}")))
                .collect(),
        );
        let mut raw = RawNode::new(&headers);
        let name = c("http-header-fields");
        let id = self.op("http-header-fields");
        // Async like every UI-thread call: a sync call can stall (or, from the render thread,
        // deadlock) while the core is busy. mpv handles requests in order, so the headers are
        // in place before the loadfile below runs.
        // SAFETY: valid handle, node tree alive for the call (mpv copies it).
        let r = unsafe {
            ffi::mpv_set_property_async(
                self.core.handle,
                id,
                name.as_ptr(),
                ffi::MPV_FORMAT_NODE,
                raw.as_mut_ptr() as *mut c_void,
            )
        };
        self.finish_op(id, r, "http-header-fields")?;

        // Per-file options: reset by mpv when the file ends, so VOD after live is clean.
        let mut opts: Vec<(String, Node)> = Vec::new();
        if let Some(s) = req.start.filter(|s| *s > 0.0) {
            opts.push(("start".into(), Node::String(format!("{s:.3}"))));
        }
        if let Some(slang) = req.subtitle_lang.as_deref().filter(|s| !s.is_empty()) {
            opts.push(("slang".into(), Node::String(slang.into())));
            opts.push(("subs-with-matching-audio".into(), Node::String("yes".into())));
        }
        if req.live {
            opts.extend(
                live_options()
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), Node::String(v.into()))),
            );
        }
        let args = Node::Map(vec![
            ("name".into(), Node::String("loadfile".into())),
            ("url".into(), Node::String(req.url.clone())),
            ("flags".into(), Node::String("replace".into())),
            ("options".into(), Node::Map(opts)),
        ]);
        self.command_node("loadfile", &args)?;
        // External subs are added on FileLoaded: sub-add needs a playing file.
        self.current_entry = None;
        self.latest_load_op = self.next_op;
        Ok(())
    }

    /// Stops playback; the player goes idle.
    pub fn stop(&mut self) -> Result<()> {
        self.live.reset();
        self.restart_due = None;
        self.current = None;
        self.command("stop", &["stop"])
    }

    // --- transport ---

    pub fn play(&mut self) -> Result<()> {
        self.set_property("pause", "no")
    }

    pub fn pause(&mut self) -> Result<()> {
        self.set_property("pause", "yes")
    }

    pub fn toggle_pause(&mut self) -> Result<()> {
        self.command("cycle pause", &["cycle", "pause"])
    }

    /// Relative seek in seconds (OSD Left/Right ±10/±30 s), keyframe-fast.
    pub fn seek_relative(&mut self, secs: f64) -> Result<()> {
        self.command("seek", &["seek", &format!("{secs:.3}"), "relative"])
    }

    /// Absolute seek in seconds, exact (resume, seek bar).
    pub fn seek_absolute(&mut self, secs: f64) -> Result<()> {
        self.command("seek", &["seek", &format!("{secs:.3}"), "absolute+exact"])
    }

    /// Jumps `delta` chapters (±1). Fails (CommandFailed) on files without chapters.
    pub fn seek_chapter(&mut self, delta: i32) -> Result<()> {
        self.command("add chapter", &["add", "chapter", &delta.to_string()])
    }

    pub fn set_volume(&mut self, percent: f64) -> Result<()> {
        self.set_property("volume", &format!("{:.1}", percent.clamp(0.0, 130.0)))
    }

    pub fn set_mute(&mut self, mute: bool) -> Result<()> {
        self.set_property("mute", if mute { "yes" } else { "no" })
    }

    // --- tracks ---

    /// Selects an audio track by mpv id; `None` disables audio. `af` is switched first (the
    /// AC-3 re-encode is for decoded audio only), so the audio chain is rebuilt once.
    pub fn set_aid(&mut self, id: Option<i64>) -> Result<()> {
        if let Some(id) = id {
            let codec = self.audio_codec(Some(id));
            self.update_af(codec.as_deref())?;
        }
        self.set_property("aid", &id.map_or("no".into(), |i| i.to_string()))
    }

    /// Codec of audio track `id`, or of the selected audio track for `None` (from the observed
    /// track list).
    fn audio_codec(&self, id: Option<i64>) -> Option<String> {
        self.snapshot
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio)
            .find(|t| id.map_or(t.selected, |i| t.id == i))
            .and_then(|t| t.codec.clone())
    }

    /// Set `af` for `codec` if it differs from what is set (async, like every UI-thread call).
    fn update_af(&mut self, codec: Option<&str>) -> Result<()> {
        if !self.config.reencode_multichannel() {
            return Ok(());
        }
        let af = self.config.audio_filter(self.config.audio, codec);
        if af == self.af {
            return Ok(());
        }
        self.af = af.to_string();
        self.set_property("af", af)
    }

    /// `on_preloaded`: tracks are known, none is selected yet and no decoder runs. Set `af` for
    /// the audio track mpv is about to pick, so a passthrough codec never meets `lavcac3enc`.
    /// Synchronous calls are fine here: the core waits for this hook and serves them.
    fn preloaded_audio(&mut self) {
        let tracks = self
            .property("track-list")
            .map(|n| parse_track_list(&n))
            .unwrap_or_default();
        let explicit = self.property("aid").and_then(|n| n.as_i64());
        let track = match explicit {
            Some(id) => tracks
                .iter()
                .find(|t| t.kind == TrackKind::Audio && t.id == id),
            None => predict_audio_track(&tracks),
        };
        let af = self
            .config
            .audio_filter(self.config.audio, track.and_then(|t| t.codec.as_deref()));
        if af == self.af {
            return;
        }
        let (k, v) = (c("af"), c(af));
        // SAFETY: valid handle and NUL-terminated strings.
        let r = unsafe { ffi::mpv_set_property_string(self.core.handle, k.as_ptr(), v.as_ptr()) };
        if r >= 0 {
            self.af = af.to_string();
        }
    }

    /// Selects a subtitle track by mpv id; `None` hides subtitles.
    pub fn set_sid(&mut self, id: Option<i64>) -> Result<()> {
        self.set_property("sid", &id.map_or("no".into(), |i| i.to_string()))
    }

    /// Adds an external subtitle (file or URL) to the playing file and selects it.
    pub fn add_external_sub(&mut self, url: &str) -> Result<()> {
        self.add_external_sub_mode(url, true)
    }

    /// Adds an external subtitle (file or URL) to the playing file; when `select` is false,
    /// the track is added without activating it (`cached`).
    pub fn add_external_sub_mode(&mut self, url: &str, select: bool) -> Result<()> {
        let mode = if select { "select" } else { "cached" };
        self.command("sub-add", &["sub-add", url, mode])
    }

    /// Switches the audio output mode at runtime (Settings menu); audio reinitializes.
    pub fn set_audio_output(&mut self, mode: AudioOutput) -> Result<()> {
        self.config.audio = mode;
        let codec = self.audio_codec(None);
        for (k, v) in self.config.audio_options(mode) {
            if k == "af" {
                // For the playing track, not the "codec unknown" default.
                let af = self.config.audio_filter(mode, codec.as_deref());
                self.af = af.to_string();
                self.set_property(k, af)?;
            } else {
                self.set_property(k, &v)?;
            }
        }
        Ok(())
    }

    // --- direct reads (synchronous; for rare, exact values) ---

    /// Exact playback position (the snapshot's is whole seconds).
    ///
    /// Blocking round trip to the core: not for the render thread or per-frame use.
    pub fn time_pos_precise(&self) -> Option<f64> {
        let mut v: f64 = 0.0;
        let name = c("time-pos");
        let r = unsafe {
            ffi::mpv_get_property(
                self.core.handle,
                name.as_ptr(),
                ffi::MPV_FORMAT_DOUBLE,
                &mut v as *mut f64 as *mut c_void,
            )
        };
        (r >= 0).then_some(v)
    }

    /// Any property as a node (diagnostics, probes). Blocking, like `time_pos_precise`.
    pub fn property(&self, name: &str) -> Option<Node> {
        let mut n = ffi::mpv_node {
            u: ffi::mpv_node_u { int64: 0 },
            format: ffi::MPV_FORMAT_NONE,
        };
        let cname = c(name);
        // SAFETY: on success mpv fills `n` with an mpv-owned tree that we copy, then free.
        unsafe {
            if ffi::mpv_get_property(
                self.core.handle,
                cname.as_ptr(),
                ffi::MPV_FORMAT_NODE,
                &mut n as *mut _ as *mut c_void,
            ) < 0
            {
                return None;
            }
            let out = Node::from_raw(&n);
            ffi::mpv_free_node_contents(&mut n);
            Some(out)
        }
    }

    // --- events ---

    /// Clears the wakeup fd, then returns every queued event (and runs a due live restart).
    /// Call on each wakeup; never blocks.
    pub fn drain_events(&mut self) -> Vec<Event> {
        let mut buf = 0u64;
        // SAFETY: nonblocking 8-byte read from our eventfd; EAGAIN just means "not signalled".
        unsafe {
            libc::read(
                self.core.wake.fd.as_raw_fd(),
                &mut buf as *mut u64 as *mut c_void,
                8,
            )
        };
        let mut out = Vec::new();
        self.service_restart(Instant::now(), &mut out);
        while let Some(e) = self.wait_event(0.0) {
            out.push(e);
        }
        // An immediate (zero-delay) live restart decided while draining.
        self.service_restart(Instant::now(), &mut out);
        out
    }

    /// When a live restart is scheduled: the instant [`Player::drain_events`] should next be
    /// called even without a wakeup.
    pub fn restart_deadline(&self) -> Option<Instant> {
        self.restart_due
    }

    /// Next event, waiting up to `timeout` seconds (0 = non-blocking). For tests and tools; the
    /// app uses `drain_events`.
    pub fn wait_event(&mut self, timeout: f64) -> Option<Event> {
        if let Some(e) = self.queued.pop_front() {
            return Some(e);
        }
        loop {
            // SAFETY: valid handle; the returned event is valid until the next wait_event call,
            // and handle_raw copies everything out of it.
            let ev = unsafe { &*ffi::mpv_wait_event(self.core.handle, timeout) };
            if ev.event_id == ffi::MPV_EVENT_NONE {
                return None;
            }
            if let Some(e) = unsafe { self.handle_raw(ev) } {
                return Some(e);
            }
        }
    }

    /// Converts one raw event, updating the snapshot and live state. `None` = internal only.
    unsafe fn handle_raw(&mut self, ev: &ffi::mpv_event) -> Option<Event> {
        match ev.event_id {
            ffi::MPV_EVENT_PROPERTY_CHANGE => {
                let p = &*(ev.data as *const ffi::mpv_event_property);
                let (prop, _, _) = OBSERVED.get((ev.reply_userdata as usize).checked_sub(1)?)?;
                let value = match p.format {
                    ffi::MPV_FORMAT_FLAG => Some(Node::Flag(*(p.data as *const i32) != 0)),
                    ffi::MPV_FORMAT_INT64 => Some(Node::Int(*(p.data as *const i64))),
                    ffi::MPV_FORMAT_DOUBLE => Some(Node::Double(*(p.data as *const f64))),
                    ffi::MPV_FORMAT_STRING => {
                        Some(Node::String(cstr(*(p.data as *const *const c_char))))
                    }
                    ffi::MPV_FORMAT_NODE => Some(Node::from_raw(p.data as *const ffi::mpv_node)),
                    _ => None,
                };
                self.snapshot.apply(*prop, value);
                if *prop == Prop::TrackList {
                    // The real selection: corrects a wrong `on_preloaded` guess (one reinit).
                    if let Some(codec) = self.audio_codec(None) {
                        if let Err(e) = self.update_af(Some(&codec)) {
                            self.queued.push_back(Event::CommandFailed {
                                what: "af",
                                error: e.message,
                            });
                        }
                    }
                }
                Some(Event::PropertyChange(*prop))
            }
            ffi::MPV_EVENT_COMMAND_REPLY | ffi::MPV_EVENT_SET_PROPERTY_REPLY => {
                let what = self.pending.remove(&ev.reply_userdata)?;
                if ev.reply_userdata == self.latest_load_op && ev.error >= 0 && !ev.data.is_null() {
                    let reply = &*(ev.data as *const ffi::mpv_event_command);
                    let result = Node::from_raw(&reply.result);
                    self.current_entry = result.get("playlist_entry_id").and_then(Node::as_i64);
                }
                (ev.error < 0).then(|| Event::CommandFailed {
                    what,
                    error: scrub(&ffi::error_string(ev.error), &self.config.secrets),
                })
            }
            ffi::MPV_EVENT_LOG_MESSAGE => {
                let m = &*(ev.data as *const ffi::mpv_event_log_message);
                Some(Event::Log {
                    level: cstr(m.level),
                    prefix: cstr(m.prefix),
                    text: scrub(cstr(m.text).trim_end(), &self.config.secrets),
                })
            }
            ffi::MPV_EVENT_START_FILE => Some(Event::StartFile),
            ffi::MPV_EVENT_FILE_LOADED => {
                let subs = self
                    .current
                    .as_ref()
                    .map(|r| r.external_subs.clone())
                    .unwrap_or_default();
                for s in subs {
                    // Added only after load: sub-add needs a playing file. Auto-select stays
                    // with mpv's slang rules ("auto"), the picker can switch to it.
                    let _ = self.command("sub-add", &["sub-add", &s, "auto"]);
                }
                Some(Event::FileLoaded)
            }
            ffi::MPV_EVENT_END_FILE => {
                let e = &*(ev.data as *const ffi::mpv_event_end_file);
                let reason = match e.reason {
                    ffi::MPV_END_FILE_REASON_EOF => EndReason::Eof,
                    ffi::MPV_END_FILE_REASON_STOP => EndReason::Stop,
                    ffi::MPV_END_FILE_REASON_QUIT => EndReason::Quit,
                    ffi::MPV_END_FILE_REASON_REDIRECT => EndReason::Redirect,
                    _ => EndReason::Error,
                };
                let error = (reason == EndReason::Error)
                    .then(|| scrub(&ffi::error_string(e.error), &self.config.secrets));
                let ours = self.current_entry == Some(e.playlist_entry_id);
                let is_live = self.current.as_ref().is_some_and(|r| r.live);
                if ours && is_live && matches!(reason, EndReason::Eof | EndReason::Error) {
                    // Report the end first, then the restart decision as a second event.
                    let now = Instant::now();
                    self.queued
                        .push_back(match self.live.on_end(&self.restart_policy, now) {
                            Decision::Restart { attempt, delay } => {
                                self.restart_due = Some(now + delay);
                                Event::LiveRestart { attempt, delay }
                            }
                            Decision::GiveUp => Event::LiveGaveUp,
                        });
                }
                Some(Event::EndFile { reason, error })
            }
            ffi::MPV_EVENT_PLAYBACK_RESTART => {
                if self.current.as_ref().is_some_and(|r| r.live) {
                    self.live.on_playing(Instant::now());
                }
                Some(Event::PlaybackRestart)
            }
            ffi::MPV_EVENT_SEEK => Some(Event::Seek),
            ffi::MPV_EVENT_IDLE => Some(Event::Idle),
            ffi::MPV_EVENT_VIDEO_RECONFIG => Some(Event::VideoReconfig),
            ffi::MPV_EVENT_AUDIO_RECONFIG => Some(Event::AudioReconfig),
            ffi::MPV_EVENT_SHUTDOWN => Some(Event::Shutdown),
            ffi::MPV_EVENT_HOOK => {
                let h = &*(ev.data as *const ffi::mpv_event_hook);
                if ev.reply_userdata == HOOK_PRELOADED {
                    self.preloaded_audio();
                }
                // Always continue, or the file never starts.
                ffi::mpv_hook_continue(self.core.handle, h.id);
                None
            }
            _ => None,
        }
    }

    /// Reloads the live stream once its restart deadline has passed.
    fn service_restart(&mut self, now: Instant, out: &mut Vec<Event>) {
        if self.restart_due.is_none_or(|due| due > now) {
            return;
        }
        self.restart_due = None;
        let Some(req) = self.current.clone() else {
            return;
        };
        if let Err(e) = self.start_load(&req) {
            out.push(Event::CommandFailed {
                what: "loadfile",
                error: e.message,
            });
        }
    }

    // --- plumbing ---

    fn op(&mut self, what: &'static str) -> u64 {
        self.next_op += 1;
        self.pending.insert(self.next_op, what);
        self.next_op
    }

    fn command(&mut self, what: &'static str, args: &[&str]) -> Result<()> {
        let owned: Vec<CString> = args.iter().map(|a| c(a)).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|a| a.as_ptr()).collect();
        ptrs.push(ptr::null());
        let id = self.op(what);
        // SAFETY: NULL-terminated array of valid strings; mpv copies the arguments.
        let r = unsafe { ffi::mpv_command_async(self.core.handle, id, ptrs.as_mut_ptr()) };
        self.finish_op(id, r, what)
    }

    fn command_node(&mut self, what: &'static str, args: &Node) -> Result<()> {
        let mut raw = RawNode::new(args);
        let id = self.op(what);
        // SAFETY: valid node tree for the call; mpv copies it.
        let r = unsafe { ffi::mpv_command_node_async(self.core.handle, id, raw.as_mut_ptr()) };
        self.finish_op(id, r, what)
    }

    fn set_property(&mut self, name: &'static str, value: &str) -> Result<()> {
        let (cn, cv) = (c(name), c(value));
        let p = cv.as_ptr();
        let id = self.op(name);
        // SAFETY: MPV_FORMAT_STRING data is a `char **`; mpv copies the string.
        let r = unsafe {
            ffi::mpv_set_property_async(
                self.core.handle,
                id,
                cn.as_ptr(),
                ffi::MPV_FORMAT_STRING,
                &p as *const _ as *mut c_void,
            )
        };
        self.finish_op(id, r, name)
    }

    fn finish_op(&mut self, id: u64, r: i32, what: &'static str) -> Result<()> {
        if r < 0 {
            self.pending.remove(&id);
        }
        check(r, || what.to_string())
    }
}

impl fmt::Debug for Player {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Player")
            .field("current", &self.current)
            .field("snapshot", &self.snapshot)
            .finish()
    }
}

/// Client API version of the linked libmpv, as `(major, minor)`.
pub fn client_api_version() -> (u32, u32) {
    let v = unsafe { ffi::mpv_client_api_version() };
    ((v >> 16) as u32, (v & 0xffff) as u32)
}

#[allow(dead_code)]
fn assert_send() {
    fn is_send<T: Send>() {}
    is_send::<Player>();
}
