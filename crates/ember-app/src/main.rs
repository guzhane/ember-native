//! ember-native: argument parsing and backend selection. The shell (`shell`: Home in `app` +
//! `draw`, the ember-ui pages and pushed screens, data, playback, sounds) is shared; only the
//! surface and the event loop differ between the desktop backend (winit + glutin, `desktop`)
//! and the Pi backend (DRM/KMS + GBM + EGL straight on the console, `kms`).

mod app;
mod art;
mod boot;
mod cmd;
mod desktop;
mod draw;
mod gl;
mod idle;
#[cfg(target_os = "linux")]
mod kms;
mod latency;
mod map;
mod playback;
mod sample;
mod shell;
mod system;
mod upnext;

use std::path::PathBuf;

use ember_core::Key;

const USAGE: &str = "\
ember-native

Data comes from ~/.config/ember/config.toml (or $EMBER_CONFIG) and the local store; with no
sources configured, or with --sample, the mockup library is shown instead.

  --sample           show the mockup library (reproducible screenshots)
  --sample-dir DIR   mockup art (default: ../kodi-skin/design/img)
  --no-report        never send playback progress or watched state to Jellyfin
  --no-sync          don't start the background sync
  --no-sfx           no UI sounds
  --no-power         log Reboot / Power Off / Restart instead of doing them
  --no-cec           leave HDMI-CEC alone (no address claim, no standby/wake frames; the
                     remote's evdev keys still work): test runs with the projector off
  --idle-standby-secs N  projector standby after N idle seconds on the menus (debugging;
                     overrides [display] idle_standby_mins, 0 disables)
  --play FILE|URL    start playing a file (debugging the video path)
  --shot FILE.png    render one 1920x1080 frame offscreen, save it, exit
  --keys K,K,...     keys to apply at start or before --shot (up,down,left,right,ok,back,...)
  --shot-size WxH    output size for --shot, letterboxed like a window (default 1920x1080)
  --loading          start in the boot loading state (logo + dots, then Home); always on
                     with --drm; with --shot, the shot shows the loading state
  --stats            log frames, texture memory (and playback state) every 5 s
  --drm              run on DRM/KMS (no X11/Wayland); the default when neither
                     WAYLAND_DISPLAY nor DISPLAY is set
  --desktop          force the winit window backend
  --drm-card PATH    DRM device to use (default: the first /dev/dri/card* with connectors)
  --drm-plane ID     KMS plane for the UI (default: an RGB overlay plane, see docs/pi-app.md)

Desktop keys: arrows, Enter = OK, Esc/Backspace = Back, I = Info, M = Menu, Space = Play/Pause,
S = Stop, H = Home, +/- = volume, Q = quit.
Both backends read commands from stdin, one per line: a key name (as for --keys),
`shot FILE.png` (read back the next frame sent to the screen) or `quit`.";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Backend {
    Auto,
    Desktop,
    Drm,
}

pub(crate) struct Args {
    sample_dir: String,
    sample: bool,
    no_report: bool,
    no_sync: bool,
    no_sfx: bool,
    no_power: bool,
    no_cec: bool,
    idle_standby_secs: Option<u64>,
    play: Option<String>,
    shot: Option<PathBuf>,
    keys: Vec<Key>,
    shot_size: (u32, u32),
    stats: bool,
    loading: bool,
    backend: Backend,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    drm_card: Option<PathBuf>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    drm_plane: Option<u32>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        sample_dir: concat!(env!("CARGO_MANIFEST_DIR"), "/../../../kodi-skin/design/img")
            .to_string(),
        sample: false,
        no_report: false,
        no_sync: false,
        no_sfx: false,
        no_power: false,
        no_cec: false,
        idle_standby_secs: None,
        play: None,
        shot: None,
        keys: Vec::new(),
        shot_size: (1920, 1080),
        stats: false,
        loading: false,
        backend: Backend::Auto,
        drm_card: None,
        drm_plane: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().ok_or(format!("{name} needs a value"));
        match a.as_str() {
            "--sample" => args.sample = true,
            "--sample-dir" => args.sample_dir = value("--sample-dir")?,
            "--no-report" => args.no_report = true,
            "--no-sync" => args.no_sync = true,
            "--no-sfx" => args.no_sfx = true,
            "--no-power" => args.no_power = true,
            "--no-cec" => args.no_cec = true,
            "--idle-standby-secs" => {
                let v = value("--idle-standby-secs")?;
                args.idle_standby_secs = Some(
                    v.parse()
                        .map_err(|_| format!("bad --idle-standby-secs '{v}'"))?,
                );
            }
            "--play" => args.play = Some(value("--play")?),
            "--shot" => args.shot = Some(value("--shot")?.into()),
            "--keys" => {
                for k in value("--keys")?.split(',').filter(|k| !k.trim().is_empty()) {
                    args.keys
                        .push(Key::parse(k).ok_or(format!("unknown key '{k}'"))?);
                }
            }
            "--shot-size" => {
                let v = value("--shot-size")?;
                let (w, h) = v.split_once('x').ok_or(format!("bad --shot-size '{v}'"))?;
                let parse = |n: &str| n.parse::<u32>().ok().filter(|n| *n > 0);
                args.shot_size = parse(w)
                    .zip(parse(h))
                    .ok_or(format!("bad --shot-size '{v}'"))?;
            }
            "--stats" => args.stats = true,
            "--loading" => args.loading = true,
            "--drm" => args.backend = Backend::Drm,
            "--desktop" => args.backend = Backend::Desktop,
            "--drm-card" => args.drm_card = Some(value("--drm-card")?.into()),
            "--drm-plane" => {
                let v = value("--drm-plane")?;
                args.drm_plane = Some(v.parse().map_err(|_| format!("bad --drm-plane '{v}'"))?);
            }
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    Ok(args)
}

/// `--drm`/`--desktop` win; otherwise a set WAYLAND_DISPLAY or DISPLAY means a desktop
/// session, and a bare console (the Pi) means DRM.
fn use_drm(backend: Backend) -> bool {
    match backend {
        Backend::Drm => true,
        Backend::Desktop => false,
        Backend::Auto => {
            let set = |v: &str| std::env::var_os(v).is_some_and(|s| !s.is_empty());
            cfg!(target_os = "linux") && !set("WAYLAND_DISPLAY") && !set("DISPLAY")
        }
    }
}

impl Args {
    pub fn shell_options(&self, drm: bool) -> shell::Options {
        shell::Options {
            sample_dir: self.sample_dir.clone(),
            sample: self.sample,
            no_report: self.no_report,
            no_sync: self.no_sync,
            no_sfx: self.no_sfx,
            no_power: self.no_power,
            idle_standby: self.idle_standby_secs.map(std::time::Duration::from_secs),
            shot: self.shot.is_some(),
            remotes: drm,
            cec: !self.no_cec,
            pi: drm,
            play: self.play.clone(),
            keys: self.keys.clone(),
            loading: self.loading || (drm && self.shot.is_none()),
            // EMBER_LOADING_HOLD=1 keeps it up on the Pi too, to read back the scanout.
            loading_hold: (self.loading && self.shot.is_some())
                || std::env::var_os("EMBER_LOADING_HOLD").is_some(),
        }
    }
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("ember: {e}\n");
            }
            eprintln!("{USAGE}");
            std::process::exit(if e.is_empty() { 0 } else { 2 });
        }
    };

    let drm = use_drm(args.backend);
    let result = if drm {
        run_drm(args)
    } else {
        desktop::run(args)
    };
    match result {
        Ok(shell::Exit::Quit) => {}
        Ok(shell::Exit::Restart) => restart(),
        Err(e) => {
            eprintln!("ember: {e}");
            std::process::exit(1);
        }
    }
}

/// Settings → Power → Restart Ember: everything (DRM master, devices, mpv) has been released
/// by the time the backend returns; start over with the same arguments.
fn restart() {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().unwrap_or_else(|_| "/proc/self/exe".into());
    let err = std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .exec();
    eprintln!("ember: restart: {err}");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
fn run_drm(args: Args) -> Result<shell::Exit, String> {
    kms::run(args)
}

#[cfg(not(target_os = "linux"))]
fn run_drm(_args: Args) -> Result<shell::Exit, String> {
    Err("the DRM backend is Linux-only".into())
}
