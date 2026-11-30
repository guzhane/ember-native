//! Headless playback probe for the Pi: plays each file with the Pi profile for a few seconds
//! and reports the active hardware decoder, decoded format, dropped frames and CPU use. No
//! render API: `vo=null` by default, or mpv's own `vo=gpu --gpu-context=drm` with `--native`
//! (needs DRM master, i.e. nothing else on the display).
//!
//!   ember-probe [--native] [--secs N] [--desktop] [--opt NAME=VALUE]... FILE...
//!
//! Audio goes to `ao=null` so the probe never touches the HDMI sink.

use std::time::{Duration, Instant};

use ember_player::{AudioOutput, Config, Event, LoadRequest, Player, Profile, VideoOutput};

fn cpu_secs() -> f64 {
    let mut ru = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: getrusage fills the struct for RUSAGE_SELF.
    let ru = unsafe {
        libc::getrusage(libc::RUSAGE_SELF, ru.as_mut_ptr());
        ru.assume_init()
    };
    let tv = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    tv(ru.ru_utime) + tv(ru.ru_stime)
}

fn prop_i64(p: &Player, name: &str) -> i64 {
    p.property(name).and_then(|n| n.as_i64()).unwrap_or(-1)
}

fn prop_str(p: &Player, name: &str) -> String {
    match p.property(name) {
        Some(n) => n.as_str().map_or_else(|| format!("{n:?}"), str::to_string),
        None => "-".into(),
    }
}

/// `audio-out-params` as `format channels@rate`, what actually went to the ALSA device.
fn audio_out(p: &Player) -> String {
    let Some(n) = p.property("audio-out-params") else {
        return "-".into();
    };
    let s = |k: &str| n.get(k).and_then(|v| v.as_str()).unwrap_or("?").to_string();
    let rate = n.get("samplerate").and_then(|v| v.as_i64()).unwrap_or(-1);
    let ch = n
        .get("channel-count")
        .and_then(|v| v.as_i64())
        .unwrap_or(-1);
    format!("{} {ch}ch@{rate} ({})", s("format"), s("hr-channels"))
}

fn main() {
    let mut files = Vec::new();
    let mut video = VideoOutput::Null;
    let mut profile = Profile::Pi;
    let mut secs = 10u64;
    let mut extra = Vec::new();
    let mut audio: Option<AudioOutput> = None;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--native" => video = VideoOutput::Native,
            "--desktop" => profile = Profile::Desktop,
            "--audio" => {
                audio = Some(match it.next().as_deref() {
                    Some("passthrough") => AudioOutput::Passthrough,
                    Some("hdmi-auto") => AudioOutput::HdmiAuto,
                    Some("stereo") => AudioOutput::StereoPcm,
                    _ => panic!("--audio passthrough|hdmi-auto|stereo"),
                })
            }
            "--opt" => {
                let kv = it.next().expect("--opt NAME=VALUE");
                let (k, v) = kv.split_once('=').expect("--opt NAME=VALUE");
                extra.push((k.to_string(), v.to_string()));
            }
            "--secs" => secs = it.next().and_then(|s| s.parse().ok()).expect("--secs N"),
            f => files.push(f.to_string()),
        }
    }
    if files.is_empty() {
        eprintln!(
            "usage: ember-probe [--native] [--secs N] [--desktop] [--audio passthrough|hdmi-auto|stereo] [--opt NAME=VALUE]... FILE..."
        );
        std::process::exit(2);
    }

    let (major, minor) = ember_player::client_api_version();
    println!("libmpv client API {major}.{minor}, profile {profile:?}, vo {video:?}");
    let mut failed = false;
    for file in files {
        let mut config = Config::new(profile, video);
        // Default: no audio device. --audio MODE: the profile's real device in that mode.
        config.null_audio = audio.is_none();
        if let Some(mode) = audio {
            config.audio = mode;
        }
        config.extra = extra.clone();
        // EMBER_PROBE_LOG=v shows e.g. which hwdec interop mpv picked.
        config.log_level = match std::env::var("EMBER_PROBE_LOG").as_deref() {
            Ok("v") => "v",
            Ok("info") => "info",
            Ok("warn") => "warn",
            _ => "error",
        };
        let mut p = Player::new(config).expect("create player");
        p.load(LoadRequest::new(file.clone())).expect("load");

        let deadline = Instant::now() + Duration::from_secs(secs + 15);
        let mut started: Option<(Instant, f64)> = None;
        let mut report = String::new();
        let mut ended = None;
        while Instant::now() < deadline {
            let Some(e) = p.wait_event(0.25) else {
                if started.is_some_and(|(t, _)| t.elapsed() >= Duration::from_secs(secs)) {
                    break;
                }
                continue;
            };
            match e {
                // hwdec-current is only meaningful once the first frame has been decoded.
                Event::PlaybackRestart if started.is_none() => {
                    started = Some((Instant::now(), cpu_secs()))
                }
                Event::EndFile { reason, error } => {
                    ended = Some(format!("{reason:?} {}", error.unwrap_or_default()));
                    break;
                }
                Event::Log { prefix, text, .. } => eprintln!("  [{prefix}] {text}"),
                _ => {}
            }
        }
        let s = p.snapshot();
        if let Some((t0, c0)) = started {
            let wall = t0.elapsed().as_secs_f64();
            let cpu = (cpu_secs() - c0) / wall * 100.0;
            let vp = s.video_params.clone().unwrap_or_default();
            report = format!(
                "hwdec={} fmt={}/{} {} pos={:.1}s cpu={cpu:.1}% (one core) drop={} decdrop={}",
                s.hwdec.as_deref().unwrap_or("no"),
                vp.pixel_format.as_deref().unwrap_or("?"),
                vp.hw_pixel_format.as_deref().unwrap_or("-"),
                s.fileinfo().unwrap_or_default(),
                p.time_pos_precise().unwrap_or(-1.0),
                prop_i64(&p, "frame-drop-count"),
                prop_i64(&p, "decoder-frame-drop-count"),
            );
            if audio.is_some() {
                report.push_str(&format!(
                    "\n  audio: codec={} spdif={:?} af={:?} out={}",
                    prop_str(&p, "audio-codec-name"),
                    prop_str(&p, "audio-spdif"),
                    prop_str(&p, "af"),
                    audio_out(&p),
                ));
            }
        }
        let video_expected = audio.is_none();
        if started.is_none() || (video_expected && profile == Profile::Pi && s.hwdec.is_none()) {
            failed = true;
        }
        let name = std::path::Path::new(&file)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        println!(
            "{}: {}{}",
            name.unwrap_or(file),
            if report.is_empty() {
                "never started"
            } else {
                &report
            },
            ended.map(|e| format!(" (ended: {e})")).unwrap_or_default()
        );
    }
    std::process::exit(failed as i32);
}
