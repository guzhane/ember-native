//! Sample screens for `examples/gallery.rs` (screenshots and manual testing). Each module
//! provides `pub fn sample(art_dir: &str) -> Box<dyn Screen>` built from the mockup art in
//! `kodi-skin/design/img`; add new named samples here only for your own module's entries.

use crate::Screen;

/// Names accepted by `gallery --screen NAME`.
pub const SCREENS: &[&str] = &[
    "jellyfin", "trex", "keyboard", "info-movie", "info-show", "live", "live-group",
    "settings", "osd", "osd-live", "profiles", "pinpad", "osd-upnext", "settings-profile",
    "profile-name",
];

pub fn sample(name: &str, art_dir: &str) -> Option<Box<dyn Screen>> {
    Some(match name {
        "jellyfin" => crate::jellyfin::sample(art_dir),
        "trex" => crate::trex::sample(art_dir),
        "keyboard" => crate::keyboard::sample(art_dir),
        "info-movie" => crate::info::sample_movie(art_dir),
        "info-show" => crate::info::sample_show(art_dir),
        "live" => crate::live::sample(art_dir),
        "live-group" => crate::live::sample_group(art_dir),
        "settings" => crate::settings::sample(art_dir),
        "osd" => crate::osd::sample(art_dir),
        "osd-live" => crate::osd::sample_live(art_dir),
        "profiles" => crate::profiles::sample(art_dir),
        "pinpad" => crate::pinpad::sample(art_dir),
        "osd-upnext" => crate::osd::upnext::sample(art_dir),
        "settings-profile" => crate::settings::sample_profile(art_dir),
        "profile-name" => crate::keyboard::sample_profile_name(art_dir),
        _ => return None,
    })
}
