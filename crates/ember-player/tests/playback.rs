//! Headless libmpv tests (vo=null, ao=null) against a clip generated with ffmpeg: testsrc video,
//! an English stereo AAC track, a German 5.1 AC-3 track, an embedded English SRT and an external
//! SRT. HTTP cases use a local TcpListener; no network access.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use ember_player::*;

/// Generated once per test binary; tests run in parallel threads.
fn media() -> &'static (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    static MEDIA: OnceLock<(tempfile::TempDir, PathBuf, PathBuf, PathBuf)> = OnceLock::new();
    MEDIA.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let srt = dir.path().join("en.srt");
        std::fs::write(
            &srt,
            "1\n00:00:00,000 --> 00:00:01,500\nHello\n\n2\n00:00:01,500 --> 00:00:03,000\nWorld\n",
        )
        .unwrap();
        let ext = dir.path().join("clip.de.srt");
        std::fs::write(&ext, "1\n00:00:00,000 --> 00:00:03,000\nHallo\n").unwrap();
        let mkv = dir.path().join("clip.mkv");
        let ts = dir.path().join("clip.ts");
        let ok = Command::new("ffmpeg")
            .args(["-v", "error", "-y"])
            .args([
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=320x240:rate=25:duration=3",
            ])
            .args(["-f", "lavfi", "-i", "sine=f=440:duration=3"])
            .args(["-f", "lavfi", "-i", "sine=f=660:duration=3"])
            .arg("-i")
            .arg(&srt)
            .args([
                "-filter_complex",
                "[1]aformat=channel_layouts=stereo[a2];[2]aformat=channel_layouts=5.1[a6]",
            ])
            .args(["-map", "0", "-map", "[a2]", "-map", "[a6]", "-map", "3"])
            .args([
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-c:a:0",
                "aac",
                "-c:a:1",
                "ac3",
                "-c:s",
                "srt",
            ])
            .args([
                "-metadata:s:a:0",
                "language=eng",
                "-metadata:s:a:0",
                "title=Stereo",
            ])
            .args([
                "-metadata:s:a:1",
                "language=ger",
                "-metadata:s:s:0",
                "language=eng",
            ])
            .args(["-disposition:a:0", "default", "-disposition:a:1", "0"])
            .arg(&mkv)
            .status()
            .expect("ffmpeg must be installed")
            .success();
        assert!(ok, "ffmpeg failed to generate the test clip");
        let ok = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-i"])
            .arg(&mkv)
            .args(["-map", "0:v", "-map", "0:a:0", "-c", "copy", "-f", "mpegts"])
            .arg(&ts)
            .status()
            .unwrap()
            .success();
        assert!(ok, "ffmpeg failed to remux to MPEG-TS");
        (dir, mkv, ext, ts)
    })
}

fn player() -> Player {
    let mut c = Config::headless(Profile::Desktop);
    c.extra.push(("hwdec".into(), "no".into()));
    Player::new(c).expect("create player")
}

/// Pumps events until `pred` holds, returning everything seen. Panics after `secs`.
fn wait_until(
    p: &mut Player,
    secs: u64,
    mut pred: impl FnMut(&Event, &Snapshot) -> bool,
) -> Vec<Event> {
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        // Mirror the app: honour a scheduled live restart.
        if p.restart_deadline().is_some_and(|d| d <= Instant::now()) {
            for e in p.drain_events() {
                let done = pred(&e, p.snapshot());
                seen.push(e);
                if done {
                    return seen;
                }
            }
        }
        if let Some(e) = p.wait_event(0.1) {
            let done = pred(&e, p.snapshot());
            seen.push(e);
            if done {
                return seen;
            }
        }
    }
    panic!("timed out; events: {seen:?}");
}

/// Waits for a snapshot condition, checking the current state first (it may already hold).
fn wait_state(p: &mut Player, secs: u64, mut pred: impl FnMut(&Snapshot) -> bool) {
    if !pred(p.snapshot()) {
        wait_until(p, secs, |_, s| pred(s));
    }
}

fn path_str(p: &Path) -> String {
    p.to_str().unwrap().to_string()
}

#[test]
fn api_version_is_2x() {
    let (major, minor) = client_api_version();
    assert_eq!(major, 2, "client API {major}.{minor}");
}

#[test]
fn load_tracks_switch_seek_eof() {
    let (_, mkv, _, _) = media();
    let mut p = player();
    p.load(LoadRequest::new(path_str(mkv))).unwrap();
    p.pause().unwrap();
    wait_until(&mut p, 10, |e, _| *e == Event::FileLoaded);
    // The first track-list arrives before mpv selects tracks; wait for the selection.
    wait_state(&mut p, 10, |s| {
        s.audio_tracks().count() == 2 && s.selected(TrackKind::Audio).is_some()
    });

    let s = p.snapshot().clone();
    let audio: Vec<_> = s.audio_tracks().collect();
    assert_eq!(audio[0].lang.as_deref(), Some("eng"));
    assert_eq!(audio[0].title.as_deref(), Some("Stereo"));
    assert_eq!(audio[0].codec.as_deref(), Some("aac"));
    assert_eq!(audio[0].channels, Some(2));
    assert!(audio[0].default && audio[0].selected, "{audio:?}");
    assert_eq!(audio[1].lang.as_deref(), Some("ger"));
    assert_eq!(audio[1].codec.as_deref(), Some("ac3"));
    assert_eq!(audio[1].channels, Some(6));
    assert!(!audio[1].selected);
    assert_eq!(audio[1].label(), "German · Dolby Digital 5.1");
    let sub = s.sub_tracks().next().unwrap();
    assert_eq!(
        (sub.lang.as_deref(), sub.codec.as_deref(), sub.external),
        (Some("eng"), Some("subrip"), false)
    );
    let video = s.selected(TrackKind::Video).unwrap();
    assert_eq!(
        (video.width, video.height, video.codec.as_deref()),
        (Some(320), Some(240), Some("h264"))
    );
    assert_eq!(s.duration.map(|d| d.round()), Some(3.0));
    assert!(!s.idle);

    // Instant track switches: the snapshot follows through property events.
    let id = audio[1].id;
    p.set_aid(Some(id)).unwrap();
    wait_state(&mut p, 5, |s| {
        s.aid == Some(id) && s.selected(TrackKind::Audio).is_some_and(|t| t.id == id)
    });
    assert_eq!(
        p.snapshot().fileinfo().as_deref(),
        Some("SD · Dolby Digital 5.1")
    );
    p.set_sid(Some(sub.id)).unwrap();
    wait_state(&mut p, 5, |s| s.sid == Some(sub.id));
    p.set_sid(None).unwrap();
    wait_state(&mut p, 5, |s| s.sid.is_none());

    p.set_volume(40.0).unwrap();
    wait_state(&mut p, 5, |s| s.volume == 40.0);

    p.seek_absolute(2.0).unwrap();
    wait_until(&mut p, 5, |e, _| *e == Event::PlaybackRestart);
    let pos = p.time_pos_precise().unwrap();
    assert!((1.9..2.2).contains(&pos), "seeked to {pos}");
    p.seek_relative(-1.0).unwrap();
    wait_until(&mut p, 5, |e, _| *e == Event::PlaybackRestart);
    assert!(p.time_pos_precise().unwrap() < 1.5);

    // No chapters: the command fails asynchronously, without blocking.
    p.seek_chapter(1).unwrap();
    wait_until(&mut p, 5, |e, _| {
        matches!(
            e,
            Event::CommandFailed {
                what: "add chapter",
                ..
            }
        )
    });

    p.play().unwrap();
    let events = wait_until(&mut p, 10, |e, _| matches!(e, Event::EndFile { .. }));
    assert!(
        events.contains(&Event::EndFile {
            reason: EndReason::Eof,
            error: None
        }),
        "{events:?}"
    );
    // ~2 s of 25 fps playback: whole-second time-pos means a handful of wakeups, not ~50.
    let ticks = events
        .iter()
        .filter(|e| **e == Event::PropertyChange(Prop::TimePos))
        .count();
    assert!(ticks <= 5, "{ticks} time-pos events");
    wait_state(&mut p, 5, |s| s.idle);
}

#[test]
fn start_position_and_external_sub() {
    let (_, mkv, ext, _) = media();
    let mut p = player();
    p.load(
        LoadRequest::new(path_str(mkv))
            .start(2.0)
            .external_sub(path_str(ext)),
    )
    .unwrap();
    p.pause().unwrap();
    wait_until(&mut p, 10, |e, _| *e == Event::PlaybackRestart);
    let pos = p.time_pos_precise().unwrap();
    assert!((1.9..2.2).contains(&pos), "started at {pos}");
    wait_state(&mut p, 5, |s| s.sub_tracks().any(|t| t.external));
    let ext_track = p
        .snapshot()
        .sub_tracks()
        .find(|t| t.external)
        .unwrap()
        .clone();
    assert!(ext_track
        .external_filename
        .as_deref()
        .unwrap()
        .ends_with("clip.de.srt"));
    p.set_sid(Some(ext_track.id)).unwrap();
    wait_state(&mut p, 5, |s| s.sid == Some(ext_track.id));
}

#[test]
fn stop_goes_idle() {
    let (_, mkv, _, _) = media();
    let mut p = player();
    assert!(p.snapshot().idle);
    p.load(LoadRequest::new(path_str(mkv))).unwrap();
    wait_until(&mut p, 10, |e, _| *e == Event::FileLoaded);
    p.stop().unwrap();
    let ev = wait_until(&mut p, 5, |e, _| matches!(e, Event::EndFile { .. }));
    assert_eq!(
        ev.last(),
        Some(&Event::EndFile {
            reason: EndReason::Stop,
            error: None
        })
    );
    wait_state(&mut p, 5, |s| s.idle);
}

#[test]
fn missing_file_reports_error() {
    let mut p = player();
    p.load(LoadRequest::new("/nonexistent/ember/clip.mkv"))
        .unwrap();
    let ev = wait_until(&mut p, 10, |e, _| matches!(e, Event::EndFile { .. }));
    assert!(
        matches!(
            ev.last(),
            Some(Event::EndFile {
                reason: EndReason::Error,
                error: Some(_)
            })
        ),
        "{ev:?}"
    );
}

fn poll_readable(fd: std::os::fd::BorrowedFd, ms: i32) -> bool {
    use std::os::fd::AsRawFd;
    let mut pfd = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid pollfd.
    unsafe { libc::poll(&mut pfd, 1, ms) == 1 && pfd.revents & libc::POLLIN != 0 }
}

#[test]
fn wakeup_fd_and_callback_signal_events() {
    let (_, mkv, _, _) = media();
    let mut p = player();
    let hits = Arc::new(Mutex::new(0u32));
    let h = hits.clone();
    p.set_wakeup_callback(move || *h.lock().unwrap() += 1);
    // Startup events are already queued: the fd must be readable without any prior drain.
    assert!(
        poll_readable(p.wakeup_fd(), 2000),
        "startup events did not signal the fd"
    );
    p.load(LoadRequest::new(path_str(mkv))).unwrap();
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    // The app's loop: block on the fd, drain, repeat — no timeouts needed in between.
    while !events.contains(&Event::FileLoaded) {
        assert!(Instant::now() < deadline, "no FileLoaded; {events:?}");
        assert!(
            poll_readable(p.wakeup_fd(), 5000),
            "wakeup fd never became readable"
        );
        events.extend(p.drain_events());
    }
    assert!(*hits.lock().unwrap() > 0, "wakeup closure never ran");
    p.pause().unwrap();
    // Paused with everything drained: the fd goes quiet (no busy wakeups). time-pos is observed
    // as whole seconds, so even playback would wake about once per second, not per frame.
    thread::sleep(Duration::from_millis(300));
    p.drain_events();
    assert!(
        !poll_readable(p.wakeup_fd(), 300),
        "fd readable while idle-paused"
    );
}

/// Minimal HTTP/1.1 server: records request headers, serves `body` for every request.
fn serve(body: Vec<u8>, content_type: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    thread::spawn(move || {
        let body = Arc::new(body);
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let (body, log) = (body.clone(), log.clone());
            // One thread per connection: FFmpeg opens a second connection to seek while the
            // first is still open.
            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut range_start = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(r) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        range_start = r.trim().split('-').next().unwrap().parse().unwrap_or(0);
                    }
                    log.lock().unwrap().push(line.trim_end().to_string());
                }
                let part = &body[range_start.min(body.len())..];
                let head = format!(
                    "HTTP/1.1 {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                    if range_start > 0 { "206 Partial Content" } else { "200 OK" },
                    part.len(),
                    range_start,
                    body.len().saturating_sub(1),
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(part);
            });
        }
    });
    (addr, seen)
}

#[test]
fn http_headers_with_commas_reach_the_server() {
    let (_, mkv, _, _) = media();
    let (base, seen) = serve(std::fs::read(mkv).unwrap(), "video/x-matroska");
    let auth =
        r#"MediaBrowser Client="Ember", Device="Pi", DeviceId="x1", Version="0.1", Token="t0k""#;
    let mut p = player();
    p.load(
        LoadRequest::new(format!("{base}/Videos/1/stream?static=true&api_key=t0k"))
            .header("Authorization", auth),
    )
    .unwrap();
    wait_until(&mut p, 10, |e, _| *e == Event::FileLoaded);
    let headers = seen.lock().unwrap().clone();
    assert!(
        headers
            .iter()
            .any(|h| *h == format!("Authorization: {auth}")),
        "{headers:?}"
    );
    // The masked request is safe to Debug-print.
    let dbg = format!("{:?}", p.current().unwrap());
    assert!(!dbg.contains("t0k"), "{dbg}");

    // The next load without headers must not inherit them.
    seen.lock().unwrap().clear();
    p.load(LoadRequest::new(format!("{base}/Videos/2/stream")))
        .unwrap();
    wait_until(&mut p, 10, |e, _| *e == Event::FileLoaded);
    assert!(!seen
        .lock()
        .unwrap()
        .iter()
        .any(|h| h.starts_with("Authorization")));
}

#[test]
fn live_stream_restarts_on_eof_and_masks_credentials() {
    let (_, _, _, ts) = media();
    let (base, seen) = serve(std::fs::read(ts).unwrap(), "video/mp2t");
    let mut c = Config::headless(Profile::Desktop);
    c.extra.push(("hwdec".into(), "no".into()));
    c.log_level = "v"; // verbose: mpv logs the URL it opens
    let mut p = Player::new(c).unwrap();
    p.restart_policy = RestartPolicy {
        max_attempts: 2,
        base_delay: Duration::from_millis(200),
        ..Default::default()
    };
    let url = format!("{base}/live/bob/s3cretpw/42.ts");
    p.load(LoadRequest::new(url).live()).unwrap();

    let events = wait_until(&mut p, 30, |e, _| *e == Event::LiveGaveUp);
    let restarts: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, Event::LiveRestart { .. }))
        .collect();
    assert_eq!(
        restarts,
        [
            &Event::LiveRestart {
                attempt: 1,
                delay: Duration::ZERO
            },
            &Event::LiveRestart {
                attempt: 2,
                delay: Duration::from_millis(200)
            },
        ]
    );
    let eofs = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                Event::EndFile {
                    reason: EndReason::Eof,
                    ..
                }
            )
        })
        .count();
    assert_eq!(eofs, 3, "initial play + 2 restarts each reach EOF");
    let gets = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.starts_with("GET /live/bob/s3cretpw/42.ts"))
        .count();
    assert!(gets >= 3, "server saw {gets} requests");

    let logs: Vec<_> = events
        .iter()
        .filter_map(|e| {
            if let Event::Log { text, .. } = e {
                Some(text)
            } else {
                None
            }
        })
        .collect();
    assert!(
        logs.iter().any(|t| t.contains("/live/***/***/42.ts")),
        "URL never logged? {logs:?}"
    );
    assert!(
        logs.iter()
            .all(|t| !t.contains("s3cretpw") && !t.contains("bob/")),
        "credential leaked"
    );
}

#[test]
fn back_to_back_live_loads_still_restart_the_current_stream() {
    let (_, _, _, ts) = media();
    let (base, _) = serve(std::fs::read(ts).unwrap(), "video/mp2t");
    let mut p = player();
    p.restart_policy = RestartPolicy {
        max_attempts: 1,
        ..Default::default()
    };
    // The first load is replaced before it starts; its end must not count, the second's must.
    p.load(LoadRequest::new(format!("{base}/live/a/b/1.ts")).live())
        .unwrap();
    p.load(LoadRequest::new(format!("{base}/live/a/b/2.ts")).live())
        .unwrap();
    let events = wait_until(&mut p, 30, |e, _| *e == Event::LiveGaveUp);
    let restarts = events
        .iter()
        .filter(|e| matches!(e, Event::LiveRestart { .. }))
        .count();
    assert_eq!(restarts, 1, "{events:?}");
}

#[test]
fn audio_output_modes_switch_at_runtime() {
    let (_, mkv, _, _) = media();
    let mut p = player();
    assert_eq!(
        p.config().audio,
        AudioOutput::HdmiAuto,
        "desktop default must not bitstream"
    );
    p.load(LoadRequest::new(path_str(mkv))).unwrap();
    p.pause().unwrap();
    wait_until(&mut p, 10, |e, _| *e == Event::PlaybackRestart);
    let mut events = Vec::new();
    for (mode, spdif, channels) in [
        (AudioOutput::Passthrough, "ac3,eac3", "auto-safe"),
        (AudioOutput::StereoPcm, "", "stereo"),
        (AudioOutput::HdmiAuto, "", "auto-safe"),
    ] {
        p.set_audio_output(mode).unwrap();
        // A seek round trip guarantees the queued property sets have been processed.
        p.seek_absolute(1.0).unwrap();
        events.extend(wait_until(&mut p, 5, |e, _| *e == Event::PlaybackRestart));
        assert_eq!(
            p.property("audio-spdif"),
            Some(Node::String(spdif.into())),
            "{mode:?}"
        );
        let ch = p.property("audio-channels").unwrap();
        assert_eq!(ch.as_str(), Some(channels), "{mode:?}");
    }
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::CommandFailed { .. })),
        "{events:?}"
    );
}

fn log_texts(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Log { text, .. } => Some(text.clone()),
            Event::CommandFailed { error, .. } => Some(error.clone()),
            Event::EndFile { error: Some(e), .. } => Some(e.clone()),
            _ => None,
        })
        .collect()
}

/// Review F1: the Jellyfin `Authorization` header (Token="…") must not reach logs at verbose
/// levels, where mpv prints `Set property: http-header-fields=[…]` and FFmpeg the request.
#[test]
fn jellyfin_token_is_masked_in_verbose_logs() {
    let (_, mkv, _, _) = media();
    let (base, _) = serve(std::fs::read(mkv).unwrap(), "video/x-matroska");
    let mut c = Config::headless(Profile::Desktop);
    c.extra.push(("hwdec".into(), "no".into()));
    c.log_level = "trace";
    let mut p = Player::new(c).unwrap();
    let auth = r#"MediaBrowser Client="Ember", Device="Pi", DeviceId="x1", Version="0.1", Token="Jf7oken9""#;
    p.load(
        LoadRequest::new(format!(
            "{base}/Videos/1/stream?static=true&api_key=Jf7oken9"
        ))
        .header("Authorization", auth),
    )
    .unwrap();
    let events = wait_until(&mut p, 10, |e, _| *e == Event::FileLoaded);
    let logs = log_texts(&events);
    assert!(
        logs.iter().any(|t| t.contains("http-header-fields")),
        "header never logged? {logs:?}"
    );
    let leaks: Vec<_> = logs.iter().filter(|t| t.contains("Jf7oken9")).collect();
    assert!(leaks.is_empty(), "token leaked: {leaks:?}");
}

/// Review F2: FFmpeg's `Connection to tcp://<host>:<port> failed` names the provider host; the
/// host is masked by the pattern rule, and any configured secret anywhere in the text.
#[test]
fn provider_host_is_scrubbed_from_error_logs() {
    let mut c = Config::headless(Profile::Desktop);
    c.extra.push(("hwdec".into(), "no".into()));
    c.log_level = "v";
    c.secrets = vec!["127.0.0.1".into()];
    let mut p = Player::new(c).unwrap();
    p.load(LoadRequest::new("http://127.0.0.1:1/live/u1/p1/1.ts"))
        .unwrap();
    let events = wait_until(&mut p, 15, |e, _| {
        matches!(
            e,
            Event::EndFile {
                reason: EndReason::Error,
                ..
            }
        )
    });
    let logs = log_texts(&events);
    assert!(
        logs.iter().any(|t| t.contains("tcp://***")),
        "connection error never logged? {logs:?}"
    );
    let leaks: Vec<_> = logs
        .iter()
        .filter(|t| t.contains("127.0.0.1") || t.contains("u1/p1"))
        .collect();
    assert!(leaks.is_empty(), "host/account leaked: {leaks:?}");
}

/// Pi profile: switching the audio mode at runtime also switches the AC-3 re-encoder (`af`),
/// which must be off for Stereo PCM and on for the two modes that may meet multichannel audio.
#[test]
fn pi_audio_modes_toggle_the_ac3_encoder_at_runtime() {
    let (_, mkv, _, _) = media();
    let mut c = Config::headless(Profile::Pi);
    c.extra.push(("hwdec".into(), "no".into()));
    let mut p = Player::new(c).unwrap();
    p.load(LoadRequest::new(path_str(mkv))).unwrap();
    p.pause().unwrap();
    wait_until(&mut p, 10, |e, _| *e == Event::PlaybackRestart);
    let filters = |p: &Player| -> Vec<String> {
        match p.property("af") {
            Some(Node::Array(a)) => a
                .iter()
                .filter_map(|f| f.get("name").and_then(Node::as_str).map(str::to_string))
                .collect(),
            other => panic!("af: {other:?}"),
        }
    };
    assert_eq!(filters(&p), ["lavcac3enc"], "Pi default (Passthrough)");
    for (mode, spdif, af) in [
        (AudioOutput::StereoPcm, "", &[][..]),
        (AudioOutput::HdmiAuto, "", &["lavcac3enc"][..]),
        (AudioOutput::Passthrough, "ac3,eac3", &["lavcac3enc"][..]),
    ] {
        p.set_audio_output(mode).unwrap();
        p.seek_absolute(1.0).unwrap();
        let events = wait_until(&mut p, 5, |e, _| *e == Event::PlaybackRestart);
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, Event::CommandFailed { .. })),
            "{mode:?}: {events:?}"
        );
        assert_eq!(p.property("audio-spdif"), Some(Node::String(spdif.into())));
        assert_eq!(filters(&p), af, "{mode:?}");
    }
}
