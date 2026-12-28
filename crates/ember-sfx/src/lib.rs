//! Felt tap UI sounds: decoded once at start, mixed and played over ALSA on a background thread.
//!
//! The Pi's `ember_hdmi` PCM is a raw `hw` device with a single substream, so it is exclusive:
//! while the UI holds it, mpv can't open it for passthrough, and vice versa. Hence the device is
//! opened only when a sound plays and closed again after [`Config::idle_close`] of silence.
//!
//! **Mute handshake.** [`Sfx::mute`] never blocks: it flags the sound thread and returns a
//! [`Released`] the caller can wait on, with a bound, until the device is closed. The thread
//! opens the PCM non-blocking and never sleeps on it for more than ~10 ms, so even a sink that
//! stopped consuming (HDMI unplugged) can't hold a mute up; a sink that takes no frames for
//! 750 ms is closed on its own. [`Sfx::set_muted`]`(true)` is `mute()` plus a wait of at most
//! [`RELEASE_WAIT`] (200 ms), and returns whether the device was released. Going through `ember_hdmi` rather than `hw:` directly also matters: its hook resets
//! the IEC958 channel-status bytes to PCM, in case the last passthrough left "non-audio" set.

mod mixer;
#[cfg(target_os = "linux")]
mod output;
mod player;
pub mod wav;

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

/// Sample rate of the bundled set and of the output stream.
pub const RATE: u32 = 48_000;

/// The Felt tap sound set.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Sound {
    /// Focus moved.
    Cursor,
    /// OK / select.
    Click,
    /// Back.
    Back,
    /// Leaving a screen or closing an overlay.
    Out,
    /// Toast / notification.
    Notify,
    /// Boot entry sound (Living Flame / Hearth Ta-Dum).
    Intro,
    /// Screenshot. Silent by design (SPEC §3): kept so callers needn't special-case it.
    Shutter,
}

impl Sound {
    pub const ALL: [Sound; 7] = [
        Sound::Cursor,
        Sound::Click,
        Sound::Back,
        Sound::Out,
        Sound::Notify,
        Sound::Intro,
        Sound::Shutter,
    ];

    /// The embedded WAV, or `None` for sounds that are silent. Embedding keeps the binary
    /// self-contained on the Pi.
    fn wav(self) -> Option<&'static [u8]> {
        Some(match self {
            Sound::Cursor => include_bytes!("../../../assets/sounds/cursor.wav"),
            Sound::Click => include_bytes!("../../../assets/sounds/click.wav"),
            Sound::Back => include_bytes!("../../../assets/sounds/back.wav"),
            Sound::Out => include_bytes!("../../../assets/sounds/out.wav"),
            Sound::Notify => include_bytes!("../../../assets/sounds/notify.wav"),
            Sound::Intro => include_bytes!("../../../assets/sounds/intro.wav"),
            Sound::Shutter => return None,
        })
    }
}

/// Output settings.
#[derive(Clone, Debug)]
pub struct Config {
    /// ALSA PCM name: `ember_hdmi` on the Pi (see tools/pi/asound.conf), `default` on a desktop.
    pub device: String,
    /// Linear gain applied to the mix (1.0 = as recorded).
    pub gain: f32,
    /// Keep the device open this long after the last sound. Re-opening costs a few ms, and an
    /// HDMI sink may swallow the start of a stream while it locks, so rapid navigation should
    /// reuse the open stream; but every open second costs ~100 wakeups/s and blocks the player.
    pub idle_close: Duration,
    /// Silence written after every fresh open, before the first sound. An HDMI sink (the
    /// soundbar) needs a few hundred ms to lock onto a newly started stream, longer than a tap
    /// sound, so without it the first tap after the device was closed was swallowed and UI
    /// sounds seemed to come and go. Delays only that first sound.
    pub preroll: Duration,
    /// Mix an inaudible 18 kHz -54 dBFS keepalive tone into preroll and idle periods so HDMI
    /// soundbars with digital auto-mute gates (e.g. Grundig DSB5000) unlock and stay awake.
    pub keepalive: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            device: "default".into(),
            gain: 1.0,
            idle_close: Duration::from_secs(3),
            preroll: Duration::ZERO,
            keepalive: false,
        }
    }
}

impl Config {
    /// Defaults for the Pi appliance.
    pub fn pi() -> Config {
        Config {
            device: "ember_hdmi".into(),
            // The bundled UI WAVs are recorded very quiet (cursor.wav is -36.5 dBFS RMS), which
            // falls below the Grundig DSB5000's audible floor at 1.0. +11 dB keeps click.wav below
            // -7 dBFS peak (plenty of headroom) while making ticks crisp.
            gain: 3.5,
            // A burst of navigation reuses the open (locked) stream; once it closes, the next
            // sound pays the pre-roll. Nothing is held while muted (playback, display asleep).
            idle_close: Duration::from_secs(60),
            // 1.2 s of keepalive wakes the Grundig DSB5000 from auto-mute (and lets it drop Dolby
            // bitstream lock cleanly after playback) before the first tap arrives.
            preroll: Duration::from_millis(1200),
            keepalive: true,
        }
    }
}

/// Stereo output (mono WAVs are duplicated; the HDMI PCM has no mono).
pub(crate) const CHANNELS: usize = 2;

/// How long [`Sfx::set_muted`]`(true)` waits for the device to be released. The sound thread
/// never sleeps on the device for more than ~10 ms, so in practice a release takes a few ms;
/// the bound only matters if the thread is wedged inside the audio library.
pub const RELEASE_WAIT: Duration = Duration::from_millis(200);

pub(crate) enum Cmd {
    Play(Sound),
    /// Wake the thread to act on the muted flag in [`Shared`].
    Mute,
    Unmute,
}

/// Mute state shared with the sound thread.
#[derive(Default)]
pub(crate) struct MuteState {
    pub muted: bool,
    /// Bumped by every mute request.
    pub mute_seq: u64,
    /// The newest mute request for which the device is known to be closed.
    pub released_seq: u64,
    /// The thread is between "may I open?" and the open returning.
    pub opening: bool,
    /// The thread has exited (normally or by panic): nothing is held any more.
    pub gone: bool,
}

#[derive(Default)]
pub(crate) struct Shared {
    state: Mutex<MuteState>,
    changed: Condvar,
}

impl Shared {
    pub(crate) fn lock(&self) -> MutexGuard<'_, MuteState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Called by the thread right before opening the device: `false` if muted.
    pub(crate) fn begin_open(&self) -> bool {
        let mut st = self.lock();
        if st.muted {
            return false;
        }
        st.opening = true;
        true
    }

    /// Called right after the open returned: `true` if a mute arrived meanwhile (the caller
    /// must then close what it opened).
    pub(crate) fn end_open(&self) -> bool {
        let mut st = self.lock();
        st.opening = false;
        st.muted
    }

    /// The device is closed as of mute request `seq`.
    pub(crate) fn released(&self, seq: u64) {
        let mut st = self.lock();
        if st.released_seq < seq {
            st.released_seq = seq;
            self.changed.notify_all();
        }
    }
}

/// Marks the thread gone on exit, including a panic (unwinding closes the device first).
struct GoneGuard(Arc<Shared>);

impl Drop for GoneGuard {
    fn drop(&mut self) {
        self.0.lock().gone = true;
        self.0.changed.notify_all();
    }
}

/// The answer to one [`Sfx::mute`] request: lets the caller wait, with a bound, until the
/// output device is closed and the exclusive HDMI PCM is free for the player.
#[must_use = "a mute is only guaranteed once wait() returns true"]
pub struct Released {
    shared: Arc<Shared>,
    pub(crate) seq: u64,
}

impl Released {
    /// Wait up to `timeout` for the device to be closed. `true` once it is (or the sound thread
    /// is gone and holds nothing); `false` on timeout, in which case the player's open may get
    /// "Device or resource busy" and should be retried.
    pub fn wait(&self, timeout: Duration) -> bool {
        let st = self.shared.lock();
        let (st, _) = self
            .shared
            .changed
            .wait_timeout_while(st, timeout, |st| st.released_seq < self.seq && !st.gone)
            .unwrap_or_else(|e| e.into_inner());
        st.released_seq >= self.seq || st.gone
    }

    /// Whether the device is already released, without waiting.
    pub fn is_released(&self) -> bool {
        self.wait(Duration::ZERO)
    }
}

/// Handle to the sound thread. Every call returns at once, except [`Sfx::set_muted`]`(true)`,
/// which waits at most [`RELEASE_WAIT`].
pub struct Sfx {
    tx: Option<Sender<Cmd>>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Sfx {
    /// Decode the sounds and start the output thread. The device itself is opened lazily on the
    /// first sound, so a missing or busy device is reported then (once), not here.
    pub fn new(config: Config) -> std::io::Result<Sfx> {
        #[cfg(target_os = "linux")]
        let opener: player::Opener = Box::new(output::open);
        #[cfg(not(target_os = "linux"))]
        let opener: player::Opener = Box::new(|_| Err("no audio backend on this OS".into()));
        Self::with_opener(config, opener)
    }

    pub(crate) fn with_opener(config: Config, opener: player::Opener) -> std::io::Result<Sfx> {
        let mut bank: Vec<Option<Arc<[i16]>>> = Vec::with_capacity(Sound::ALL.len());
        for s in Sound::ALL {
            let pcm = match s.wav() {
                Some(bytes) => {
                    let pcm = wav::decode(bytes)
                        .map_err(|e| std::io::Error::other(format!("{s:?}: {e}")))?;
                    if pcm.rate != RATE {
                        return Err(std::io::Error::other(format!(
                            "{s:?}: {} Hz, need {RATE}",
                            pcm.rate
                        )));
                    }
                    Some(Arc::from(pcm.into_stereo()))
                }
                None => None,
            };
            bank.push(pcm);
        }
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel();
        let sh = shared.clone();
        let thread = std::thread::Builder::new()
            .name("ember-sfx".into())
            .spawn(move || {
                let _gone = GoneGuard(sh.clone());
                player::Player::new(config, bank, sh, opener).run(rx);
            })?;
        Ok(Sfx {
            tx: Some(tx),
            shared,
            thread: Some(thread),
        })
    }

    /// Play a sound now, mixed over anything already playing. Dropped while muted.
    pub fn play(&self, sound: Sound) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::Play(sound));
        }
    }

    /// Mute without blocking: sounds stop, and the sound thread closes the device within a
    /// few ms. Wait on the returned [`Released`] (bounded) before opening the same exclusive
    /// device elsewhere, e.g. before mpv opens `ember_hdmi`:
    ///
    /// ```no_run
    /// # let sfx = ember_sfx::Sfx::new(ember_sfx::Config::pi()).unwrap();
    /// if !sfx.mute().wait(ember_sfx::RELEASE_WAIT) {
    ///     eprintln!("sound device not released yet; the player may need to retry");
    /// }
    /// ```
    pub fn mute(&self) -> Released {
        let seq = {
            let mut st = self.shared.lock();
            st.muted = true;
            st.mute_seq += 1;
            st.mute_seq
        };
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::Mute);
        }
        Released {
            shared: self.shared.clone(),
            seq,
        }
    }

    /// Unmute without blocking. The device is reopened on the next sound.
    pub fn unmute(&self) {
        self.shared.lock().muted = false;
        if let Some(tx) = &self.tx {
            let _ = tx.send(Cmd::Unmute);
        }
    }

    /// Mute (e.g. while video plays) or unmute. Muting waits at most [`RELEASE_WAIT`] for the
    /// output device to be closed, so the player can open the same exclusive device right
    /// after, and returns whether it was released in time. Unmuting never waits and returns
    /// `true`.
    pub fn set_muted(&self, muted: bool) -> bool {
        if muted {
            self.mute().wait(RELEASE_WAIT)
        } else {
            self.unmute();
            true
        }
    }
}

impl Drop for Sfx {
    fn drop(&mut self) {
        drop(self.tx.take()); // the thread exits when the channel closes
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
