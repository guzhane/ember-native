//! libmpv playback engine (SPEC §5.6): playback control, tracks, a property snapshot for the
//! OSD and fileinfo badge, Live TV reconnects, and video rendering through `mpv_render_context`
//! (desktop FBO, or the Pi's DRM primary plane).
//!
//! Event-driven: mpv's wakeup signals [`Player::wakeup_fd`] (and an optional closure), and the
//! render context's update callback signals new frames; the app drains state on its own thread.
//!
//! Linking: `pkg-config mpv` by default, `EMBER_MPV_LIB_DIR=/opt/ember/lib` (or a sysroot copy of
//! it) for the Pi's custom V4L2-request build; see `build.rs`.

mod ffi;
mod live;
mod mask;
mod node;
mod options;
mod player;
mod render;
mod snapshot;
mod tracks;

pub use live::RestartPolicy;
pub use mask::{mask_secrets, scrub, MIN_SECRET_LEN};
pub use node::Node;
pub use options::{live_options, AudioOutput, Config, Profile, VideoOutput, AC3_REENCODE_FILTER};
pub use player::{client_api_version, EndReason, Error, Event, LoadRequest, Player, Result};
pub use render::{DrmDisplay, RenderContext};
pub use snapshot::{resolution_label, Hdr, Prop, Snapshot, VideoParams};
pub use tracks::{audio_description, language_name, Track, TrackKind};
