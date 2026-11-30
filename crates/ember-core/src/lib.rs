//! Shared vocabulary for ember-native: design tokens, geometry, input keys and tweens.
//! No platform or GL dependencies live here.

pub mod anim;
pub mod boot;
pub mod color;
pub mod geom;
pub mod input;

pub use anim::Tween;
pub use color::Color;
pub use geom::Rect;
pub use input::Key;
