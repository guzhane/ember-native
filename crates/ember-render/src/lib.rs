//! Minimal batched GLES2 renderer for the Ember 10-foot UI.
//!
//! Everything is drawn in a 1920x1080 virtual canvas and scaled to the output. The renderer
//! owns no window: a backend hands it a `glow::Context` (winit/glutin on the desktop,
//! DRM/GBM/EGL on the Pi).
//!
//! Built for a fill-rate-bound tiler (Mali-T720 at 1080p: ~2.5 ms per full-screen layer,
//! ~3.3 ms for the clear and write-out alone):
//! - one small fragment program per primitive kind (flat, texture, glyph, rounded-rect
//!   SDF, textured SDF), mediump colour maths;
//! - rounded rects split into a plain interior and thin SDF edge bands/corners;
//! - occlusion culling of pieces hidden under later opaque ones;
//! - cached background layers (`layer.rs`), including crossfades between two of them.
//!
//! Diagnostics (environment): `EMBER_RENDER_PROF=N` per-program GPU breakdown every N
//! frames, `EMBER_RENDER_LOG=1` per-frame submit/GPU times, `EMBER_RENDER=...` knobs
//! (`nosplit`, `nocull`, `nocache`, `nowarm`, `forcecache`, `check`, `checkmix`,
//! `checkmid`, `checkfold`).

mod images;
mod renderer;
mod text;

pub use images::{Fit, ImageReq};
pub use renderer::{scale_for, Renderer, CANVAS_H, CANVAS_W};
pub use text::{Align, TextStyle, Weight};

pub use glow;

use std::path::Path;

/// Wakes the event loop from a worker thread when an image finishes decoding.
pub type Waker = std::sync::Arc<dyn Fn() + Send + Sync>;

/// Write top-down RGBA pixels as a PNG (used by `--shot`).
pub fn save_png(path: &Path, w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    image::save_buffer(path, rgba, w, h, image::ExtendedColorType::Rgba8).map_err(|e| e.to_string())
}
