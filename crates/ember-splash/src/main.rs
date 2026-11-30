//! ember-splash: the Ember logo with three amber loading dots, from early boot until ember-app
//! puts its first frame on screen. No GL: one KMS dumb buffer, written by the CPU.
//!
//! The handoff has no black frame because of three kernel rules (docs/pi-boot.md, "Boot
//! splash"):
//! - A fresh `open()` of the card becomes DRM master only while nobody is master, and an fd
//!   that was never master cannot become one later without CAP_SYS_ADMIN (ember runs as
//!   `User=ember`). So the splash modesets once and then drops master; ember-app waits on
//!   `/run/ember-splash.hold` (removed right after the drop) before its ordinary open, which
//!   then becomes master. READY comes at once, so ember.service execs (and loads) meanwhile.
//! - Before that one modeset the splash waits up to 2 s for a good EDID: dw-hdmi picks HDMI vs
//!   DVI mode (audio, infoframes) when the encoder is enabled, and ember-app's commit of the
//!   same mode is only a plane update. Without an EDID it shows CEA 1080p60 and, if the EDID
//!   reads within 2 s more, switches the CRTC off and on before letting go.
//! - After the drop the splash animates by writing straight into the buffer being scanned
//!   out: no commits, no master needed. Only the dots' box changes, ~30 times a second.
//! - Closing an fd removes its framebuffers and switches off any plane still showing one, and
//!   the last close of the card brings fbcon back. So the splash keeps its fd open until
//!   ember-app's first commit has replaced its buffer on the UI plane (same plane, same mode:
//!   a plane update, not a modeset), then exits.
//!
//!   ember-splash                 run (as the early systemd unit)
//!   ember-splash --shot FILE     read back what is scanned out on the UI plane now (root)

#[cfg(target_os = "linux")]
#[allow(dead_code)]
#[path = "../../ember-app/src/kms/output.rs"]
mod output;

#[cfg(target_os = "linux")]
mod splash;

fn main() {
    #[cfg(target_os = "linux")]
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let r = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            [] => splash::run(),
            ["--shot", path] => splash::shot(std::path::Path::new(path)),
            _ => Err("usage: ember-splash [--shot FILE.png]".into()),
        };
        if let Err(e) = r {
            eprintln!("ember-splash: {e}");
            // Not worth a failed unit: ember.service starts either way (Wants=), and no
            // display or a busy card is a normal state (projector off, an app already up).
            std::process::exit(0);
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        eprintln!("ember-splash: Linux (KMS) only");
        std::process::exit(1);
    }
}
