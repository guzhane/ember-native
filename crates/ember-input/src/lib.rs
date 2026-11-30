//! Remote input for the Pi: the 2.4 GHz air-mouse and the TV remote (HDMI-CEC), mapped onto
//! [`ember_core::input::Key`].
//!
//! [`Input::start`] spawns one thread that `poll`s every remote evdev node, an inotify watch on
//! `/dev/input` (hotplug) and `/dev/cec0`. It sleeps until a key arrives: the air-mouse gyro is
//! masked in the kernel, so holding the remote costs nothing. On a desktop without access to
//! those devices it starts with nothing open and never calls back.
//!
//! Robustness: remote nodes and the CEC adapter are hotplugged (inotify on `/dev/input` and on
//! the adapter's directory); an adapter error (POLLERR/POLLHUP) closes it and reopens it with
//! backoff instead of spinning; a remote node whose read fails but which still exists is
//! reopened on a short timer. Ready nodes are read before hotplug events are applied, so a key
//! that arrives right before a USB re-enumeration is still delivered. See `cec.rs` for when we
//! claim HDMI-CEC Active Source.

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod announce;
pub mod cec_proto;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod claim;
pub mod keymap;
pub mod volume;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod wake;

#[cfg(target_os = "linux")]
mod backend;
#[cfg(target_os = "linux")]
mod cec;
#[cfg(target_os = "linux")]
pub mod evdev;
#[cfg(target_os = "linux")]
mod sys;

use ember_core::input::Key;
use std::path::PathBuf;
pub use volume::Volume;

/// Options for [`Input::start_with`]; [`Input::start`] uses the defaults.
#[derive(Clone, Debug)]
pub struct Config {
    /// Grab nodes exclusively (EVIOCGRAB) so keys don't also reach the console on tty1.
    pub grab: bool,
    /// Also take any keyboard-like device, not just the known remotes. Leave off on a desktop:
    /// it would grab your own keyboard.
    pub any_keyboard: bool,
    /// CEC adapter, or `None` to leave CEC alone.
    pub cec_device: Option<PathBuf>,
    /// Name the TV shows for us (at most 14 bytes).
    pub osd_name: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            grab: true,
            any_keyboard: false,
            cec_device: Some(PathBuf::from("/dev/cec0")),
            osd_name: "Ember".to_string(),
        }
    }
}

/// Running input backend. Dropping it stops the thread, ungrabs the devices and releases the
/// CEC logical address.
pub struct Input {
    #[cfg(target_os = "linux")]
    inner: Option<backend::Handle>,
}

impl Input {
    /// Start with [`Config::default`]. `on_key` runs on the input thread.
    pub fn start(on_key: impl FnMut(Key) + Send + 'static) -> std::io::Result<Input> {
        Self::start_with(Config::default(), on_key)
    }

    /// Start with explicit options. Missing or inaccessible devices are not an error; only
    /// failing to set up the thread's own plumbing is.
    pub fn start_with(
        config: Config,
        on_key: impl FnMut(Key) + Send + 'static,
    ) -> std::io::Result<Input> {
        #[cfg(target_os = "linux")]
        {
            Ok(Input {
                inner: Some(backend::Handle::spawn(config, Box::new(on_key))?),
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (config, on_key);
            Ok(Input {})
        }
    }
}

impl Input {
    /// Ask the TV to switch to us: send HDMI-CEC `<Active Source>` now, or as soon as the
    /// adapter is ready, but only if the TV reports that it is on (a TV in standby is left
    /// alone; use [`Input::display_wake`] to turn it on). Returns at once. Ember announces on
    /// its own only once at start (same gate) and when a remote key arrives while another source
    /// is shown; call this when the app wants the screen for another reason.
    pub fn announce_active_source(&self) {
        #[cfg(target_os = "linux")]
        if let Some(h) = &self.inner {
            h.announce_active_source();
        }
    }
}

impl Input {
    /// Put the display in standby: HDMI-CEC `<Standby>` to the TV and to the audio system (not
    /// broadcast, so other HDMI devices stay on). Returns at once; the CEC thread sends it, or
    /// ignores it (logged) without a claimed logical address. Until [`Input::display_wake`] or
    /// a key on one of our remotes, Ember announces nothing on its own, so a restart or
    /// reconnect can't turn the display back on.
    pub fn display_standby(&self) {
        #[cfg(target_os = "linux")]
        if let Some(h) = &self.inner {
            h.display_standby();
        }
    }

    /// Turn the display on and show Ember: `<Image View On>` to the TV, then `<Active Source>`
    /// (the audio system follows the TV). Returns at once; ignored (logged) without a claimed
    /// logical address.
    pub fn display_wake(&self) {
        #[cfg(target_os = "linux")]
        if let Some(h) = &self.inner {
            h.display_wake();
        }
    }

    /// Ask the TV for its power state again (`<Give Device Power Status>`: a query, it never
    /// turns anything on). The answer shows in [`Input::display_power`] a moment later.
    /// Returns at once.
    pub fn query_display_power(&self) {
        #[cfg(target_os = "linux")]
        if let Some(h) = &self.inner {
            h.query_display_power();
        }
    }

    /// The TV's power state as it last reported it: `Some(true)` on (or turning on),
    /// `Some(false)` standby (or turning off), `None` unknown (no CEC, or no answer yet). Asked
    /// a few seconds after the address is claimed and after standby/wake; also updated when the
    /// TV broadcasts `<Standby>`. Cheap (an atomic load).
    pub fn display_power(&self) -> Option<bool> {
        #[cfg(target_os = "linux")]
        if let Some(h) = &self.inner {
            return h.display_power();
        }
        None
    }
}

impl Input {
    /// Volume to the audio system (the soundbar): HDMI-CEC `<User Control Pressed>` Volume Up /
    /// Down / Mute + `<User Control Released>`, rate limited for held keys. Returns at once; the
    /// CEC thread sends it, or logs and drops it without a claimed logical address. Call it for
    /// every press and autorepeat; check [`Input::audio_system`] to decide whether a local
    /// fallback (the player's own volume) is needed as well.
    pub fn volume(&self, v: Volume) {
        #[cfg(target_os = "linux")]
        if let Some(h) = &self.inner {
            h.volume(v);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = v;
    }

    /// Whether an audio system answers on the bus: `Some(true)` once it acknowledged a frame or
    /// spoke, `Some(false)` after a frame to it went unacknowledged, `None` before either (or
    /// without CEC). Cheap (an atomic load).
    pub fn audio_system(&self) -> Option<bool> {
        #[cfg(target_os = "linux")]
        if let Some(h) = &self.inner {
            return h.audio_system();
        }
        None
    }

    /// The audio system's last reported `(volume 0..=100, muted)`, asked ~0.6 s after volume
    /// keys. Cheap (an atomic load).
    pub fn audio_volume(&self) -> Option<(u8, bool)> {
        #[cfg(target_os = "linux")]
        if let Some(h) = &self.inner {
            return h.audio_volume();
        }
        None
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(h) = self.inner.take() {
            h.stop();
        }
    }
}
