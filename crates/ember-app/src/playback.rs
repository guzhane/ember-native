//! One playback session: an mpv core (`vo=libmpv`) whose frames the app draws itself through
//! `mpv_render_context` into its own framebuffer, under the UI, in the same frame. Desktop and
//! Pi take the same path: on the Pi, mpv imports the V4L2 decoder's buffers into GL as EGL
//! dma-bufs (see docs/reports/player.md), so no DRM plane juggling is needed.
//!
//! A session lives from Play to stop; dropping it tears mpv down, which also closes the audio
//! device (the Pi's `ember_hdmi` is exclusive with UI sounds).

use std::sync::Arc;
use std::time::Instant;

use ember_player::{
    AudioOutput, Config, DrmDisplay, Event, LoadRequest, Player, Profile, RenderContext, Snapshot,
    TrackKind, VideoOutput,
};
use ember_ui::osd::{PlaybackState, Track};
use ember_ui::ItemRef;

use crate::gl::ProcFn;

/// What is playing, for reporting and resume.
#[derive(Clone, Debug)]
pub enum What {
    /// Jellyfin or Trex VOD.
    Vod(ItemRef),
    /// Live channel (Xtream stream id in the ref).
    Live(ItemRef),
    /// `--play FILE`: a local file or URL, no reporting.
    File,
}

pub struct Session {
    pub what: What,
    // Field order: the render context goes first (it also holds the core alive).
    // `None` only in headless tests.
    render: Option<RenderContext>,
    player: Player,
    /// Ties Jellyfin's start/progress/stop reports together.
    pub play_session_id: String,
    pub loaded: bool,
    /// Last Jellyfin progress report / Trex history write.
    pub last_report: Instant,
    /// Media duration from the store, until mpv knows better.
    pub known_duration: f64,
}

pub struct Start {
    pub what: What,
    pub load: LoadRequest,
    pub profile: Profile,
    pub audio: AudioOutput,
    pub known_duration: f64,
    /// Provider host, user names, passwords, tokens: scrubbed from every mpv log and error.
    pub secrets: Vec<String>,
    /// Pi KMS backend: DRM display for zero-copy `v4l2request-overlay` plane scanout.
    pub drm: Option<DrmDisplay>,
}

/// Dropping a session is the one way playback ends: `mpv_terminate_destroy` (via the player's
/// core, after the render context) returns only once mpv has quit, i.e. its demuxer and
/// network threads have stopped (the provider connection is closed, live reconnects with
/// them), and the audio output is closed. Nothing of a session outlives it.
impl Session {
    /// Create mpv and its render context on the GL thread (the context must be current) and
    /// start loading. `wake` must only signal the event loop.
    pub fn start(
        s: Start,
        proc: &ProcFn,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Session, String> {
        let mut cfg = Config::new(s.profile, VideoOutput::RenderApi);
        cfg.audio = s.audio;
        cfg.log_level = "warn";
        cfg.secrets = s.secrets;
        if s.profile == Profile::Desktop {
            // auto-safe alone probes Vulkan and CUDA first, which logs a burst of errors on
            // machines without them. VA-API is what the desktop uses: `vaapi` where the GL
            // interop works, else `vaapi-copy` (the render context gets no Wayland/X11
            // display); auto-safe only if neither does.
            cfg.extra
                .push(("hwdec".into(), "vaapi,vaapi-copy,auto-safe".into()));
        }
        if let Ok(v) = std::env::var("EMBER_MPV_OPTS") {
            // Diagnostics: `k=v,k=v` applied last (e.g. hwdec=no).
            for kv in v.split(',') {
                if let Some((k, v)) = kv.split_once('=') {
                    cfg.extra.push((k.trim().into(), v.trim().into()));
                }
            }
        }
        let mut player = Player::new(cfg).map_err(|e| e.to_string())?;
        let w = wake.clone();
        player.set_wakeup_callback(move || w());
        let proc = proc.clone();
        let w = wake.clone();
        let render = match s.drm {
            Some(drm) => unsafe {
                RenderContext::new_drm(
                    &player,
                    move |name| proc(name),
                    Some(Box::new(move || w())),
                    drm,
                )
            },
            None => RenderContext::new_gl(
                &player,
                move |name| proc(name),
                Some(Box::new(move || w())),
            ),
        }
        .map_err(|e| e.to_string())?;
        player.load(s.load).map_err(|e| e.to_string())?;
        let now = Instant::now();
        Ok(Session {
            what: s.what,
            render: Some(render),
            player,
            play_session_id: format!(
                "ember-{}",
                now.elapsed().as_nanos() ^ std::process::id() as u128
            ),
            loaded: false,
            last_report: now,
            known_duration: s.known_duration,
        })
    }

    /// Tests: mpv with no video or audio output (`vo=null`, `ao=null`), no GL needed.
    #[cfg(test)]
    pub fn headless(what: What, load: LoadRequest) -> Result<Session, String> {
        let mut player =
            Player::new(Config::headless(Profile::Desktop)).map_err(|e| e.to_string())?;
        player.load(load).map_err(|e| e.to_string())?;
        let now = Instant::now();
        Ok(Session {
            what,
            render: None,
            player,
            play_session_id: "test".into(),
            loaded: false,
            last_report: now,
            known_duration: 0.0,
        })
    }

    pub fn player(&mut self) -> &mut Player {
        &mut self.player
    }

    /// When the player's scheduled live restart is due (see `Player::restart_deadline`).
    pub fn restart_deadline(&self) -> Option<std::time::Instant> {
        self.player.restart_deadline()
    }

    pub fn snapshot(&self) -> &Snapshot {
        self.player.snapshot()
    }

    pub fn drain(&mut self) -> Vec<Event> {
        self.player.drain_events()
    }

    /// After a wakeup: true when mpv has a new frame to draw.
    pub fn frame_due(&self) -> bool {
        self.render.as_ref().is_some_and(|r| r.update())
    }

    /// Draw the current video frame into the default framebuffer (`w` x `h`).
    pub fn render(&self, w: u32, h: u32) {
        if let Some(r) = &self.render {
            if let Err(e) = r.render(0, w as i32, h as i32, true) {
                eprintln!("ember: video render: {e}");
            }
        }
    }

    /// Pi: set the `drmModeAtomicReq *` that mpv adds its hardware video-plane properties to
    /// during the next [`Session::render`].
    #[allow(dead_code)]
    pub unsafe fn set_atomic_request(&self, req: *mut std::ffi::c_void) {
        if let Some(r) = &self.render {
            r.set_atomic_request(req);
        }
    }

    pub fn report_swap(&self) {
        if let Some(r) = &self.render {
            r.report_swap();
        }
    }

    pub fn position(&self) -> f64 {
        self.snapshot().time_pos.unwrap_or(0.0)
    }

    pub fn duration(&self) -> f64 {
        self.snapshot()
            .duration
            .filter(|d| *d > 0.0)
            .unwrap_or(self.known_duration)
    }

    pub fn is_live(&self) -> bool {
        matches!(self.what, What::Live(_))
    }

    /// `--stats` line while playing: decoder, drops, position.
    pub fn stats(&self) -> String {
        let s = self.snapshot();
        let int = |name: &str| {
            self.player
                .property(name)
                .and_then(|n| n.as_i64())
                .map_or("-".to_string(), |v| v.to_string())
        };
        // Diagnostics: EMBER_STATS_PROPS=a,b logs those mpv properties too (e.g. vo-passes).
        let extra: String = std::env::var("EMBER_STATS_PROPS")
            .unwrap_or_default()
            .split(',')
            .filter(|k| !k.is_empty())
            .map(|k| format!(" {k}={:?}", self.player.property(k)))
            .collect();
        format!(
            "play: hwdec={} pos={:.0}/{:.0}s paused={} drops(vo)={} drops(dec)={} {}{extra}",
            s.hwdec.as_deref().unwrap_or("no"),
            s.time_pos.unwrap_or(0.0),
            self.duration(),
            s.paused,
            int("frame-drop-count"),
            int("decoder-frame-drop-count"),
            s.video_label().unwrap_or_default(),
        )
    }
}

/// Copy the player's state into the OSD view model.
pub fn apply(st: &mut PlaybackState, s: &Snapshot, duration: f64, fallback_fileinfo: &str) {
    st.position = s.time_pos.unwrap_or(0.0);
    st.duration = if st.live { 0.0 } else { duration };
    st.cached = s.cache_duration.unwrap_or(0.0);
    st.paused = s.paused;
    let track = |t: &ember_player::Track| Track {
        id: t.id,
        lang: t.lang.clone().unwrap_or_default(),
        title: t.title.clone().unwrap_or_default(),
        codec: t.codec.clone().unwrap_or_default(),
        channels: t.channels,
        forced: t.forced,
        hearing_impaired: t.hearing_impaired,
        selected: t.selected,
    };
    st.audio = s
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Audio)
        .map(track)
        .collect();
    st.subtitles = s
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Sub)
        .map(track)
        .collect();
    st.fileinfo = s
        .fileinfo()
        .unwrap_or_else(|| fallback_fileinfo.to_string());
    st.clock = clock_secs();
}

/// Local time of day in seconds.
pub fn clock_secs() -> u32 {
    let t = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    (tm.tm_hour * 3600 + tm.tm_min * 60 + tm.tm_sec) as u32
}

pub fn ui_audio(a: ember_ui::AudioOutput) -> AudioOutput {
    match a {
        ember_ui::AudioOutput::HdmiAuto => AudioOutput::HdmiAuto,
        ember_ui::AudioOutput::Passthrough => AudioOutput::Passthrough,
        ember_ui::AudioOutput::StereoPcm => AudioOutput::StereoPcm,
    }
}
