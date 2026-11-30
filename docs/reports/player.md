# ember-player — final report (worker: player)

## Files (all under crates/ember-player/)
- Cargo.toml (deps: libc; build-dep pkg-config; dev-deps tempfile, glow, glutin, glutin-winit, raw-window-handle, winit — all versions already in Cargo.lock/registry)
- build.rs — `pkg-config mpv >= 2.1`, or `EMBER_MPV_LIB_DIR=<dir>` to link `<dir>/libmpv.so` directly (Pi sysroot; the Pi mpv.pc has a long Requires.private chain).
- src/ffi.rs — hand-written bindings (~25 fns + render/DRM structs, layout test). Chosen over the libmpv2 crate: it doesn't wrap `mpv_opengl_drm_params_v2` / draw-surface size, and no bindgen/libclang keeps the arm64 cross-build trivial.
- src/node.rs — owned `Node` <-> `mpv_node` (both directions).
- src/player.rs — `Player`, `LoadRequest`, `Event`, `EndReason`, `Error`.
- src/snapshot.rs — `Snapshot`, `Prop`, `VideoParams`, `Hdr`, fileinfo badge.
- src/tracks.rs — `Track`, `TrackKind`, labels ("German · Dolby Digital 5.1").
- src/options.rs — `Profile {Desktop, Pi}`, `VideoOutput {RenderApi, Native, Null}`, `AudioOutput {HdmiAuto, Passthrough, StereoPcm}`, `Config`, `live_options()`.
- src/live.rs — `RestartPolicy` + restart-on-EOF state machine (deadline-based, no sleeping).
- src/render.rs — `RenderContext::new_gl` (desktop FBO) and `unsafe new_drm` (DRM_DISPLAY_V2 + draw surface size, heap-pinned params, `set_atomic_request` per frame).
- src/mask.rs — `mask_secrets` (Xtream /live|movie|series/<u>/<p>/ and api_key/token/password/username query values) applied to mpv log lines, media-title, external sub names and `LoadRequest`'s Debug.
- tests/playback.rs — 10 headless tests (vo=null/ao=null) on an ffmpeg-generated clip.
- examples/ember-play.rs — winit window via the render API (`--check` reads back the centre pixel).
- examples/ember-probe.rs — headless Pi probe (vo=null or `--native` vo=gpu drm; `--opt k=v`).
- scripts/pi-probe.sh — pulls /opt/ember/{lib,include} from the Pi into target/player/pi-sysroot, cross-builds ember-probe in `ember-player-xbuild:trixie` (FROM ember-xbuild:trixie + rustup aarch64), copies to ~/player/ on the Pi and runs it.

## Public API
- `Player::new(Config)`; `wakeup_fd()` (eventfd, poll it) and `set_wakeup_callback(f)` (runs once immediately, then on every mpv wakeup); `drain_events() -> Vec<Event>` (clears fd, never blocks, runs due live restarts); `restart_deadline()`; `wait_event(timeout)` for tools.
- `load(LoadRequest{url, http_headers, start, live, external_subs})` (builder: `.header() .start() .live() .external_sub()`), `stop`, `play/pause/toggle_pause`, `seek_relative/seek_absolute/seek_chapter`, `set_volume/set_mute`, `set_aid/set_sid(Option<i64>)`, `add_external_sub`, `set_audio_output(AudioOutput)`.
- `snapshot() -> &Snapshot`: time_pos (whole seconds, so ~1 wakeup/s), duration, paused, eof_reached, idle, seekable, buffering, cache_percent, cache_duration, volume, muted, aid, sid, chapter(s), media_title (masked), video_params (w/h/pixfmt/hw-pixfmt/primaries/gamma → HDR), hwdec, tracks. Helpers: `audio_tracks() sub_tracks() selected(kind) video_label() fileinfo()` → "1080p · Dolby Digital 5.1", "4K HDR · Dolby Digital Plus 5.1".
- Blocking reads (not for the render thread): `time_pos_precise()`, `property(name)`.
- Events: StartFile, FileLoaded, EndFile{reason, error}, PlaybackRestart, Seek, Idle, Video/AudioReconfig, PropertyChange(Prop), CommandFailed{what, error}, Log{level,prefix,text (masked)}, LiveRestart{attempt, delay}, LiveGaveUp, Shutdown.
- All UI-facing calls (incl. the http-header-fields set before loadfile) are mpv *_async: never stall the UI/render thread.
- `RenderContext::{new_gl, new_drm, update, render(fbo,w,h,flip_y), report_swap, set_atomic_request}`; holds an Arc of the core so it is always freed before mpv_terminate_destroy.

## Verification
- `cargo test -p ember-player`: 13 unit + 10 integration pass (load, track list incl. lang/title/codec/channels/default/selected/external, aid/sid switching, volume, absolute/relative seek, chapter-less seek_chapter → CommandFailed, EOF, stop → idle, missing file → EndFile Error, start position, external SRT, wakeup fd readable + callback + quiet when paused, ≤5 time-pos events for 2 s playback, Jellyfin-style Authorization header with commas reaches a local HTTP server intact and isn't inherited by the next load, live restart backoff + give-up over a local MPEG-TS server, credentials never appear in verbose mpv logs, back-to-back live loads, runtime audio-mode switching). `cargo clippy -p ember-player --all-targets` clean, fmt applied.
- Desktop render API: `ember-play clip --check` → centre pixel rgba[209,210,61] (testsrc), with real audio on PipeWire.
- Pi (`scripts/pi-probe.sh`), libmpv 2.5 from /opt/ember, ao=null:
  - vo=null → software decode (no hwdec device without a VO).
  - `--native` (vo=gpu, gpu-context=drm): h264-1080p hwdec=v4l2request 13.8% of one core, hevc10-1080p 17.3%, hevc10-2160p 30–36%, all 0 dropped frames.
  - FINDING: during that playback DRM debugfs shows only the overlay draw plane (33, 1920x1080 AR24) with an fb; the primary "drmprime" plane (39) has fb=0, also with `gpu-hwdec-interop=v4l2request-overlay`. So mpv composites V4L2 frames through GL (EGL dma-buf import), not on the primary plane, contrary to the docs/phase0-pi.md assumption. Forcing `drmprime-overlay` loses hwdec. Implication: on the Pi a plain `RenderContext::new_gl` into the app's FBO probably gets the same hw decode; the DRM_DISPLAY_V2 path (`new_drm`) is compile-checked only.

## Decisions to flag
- Audio modes (SPEC §5.7 reading): HdmiAuto = decode to multichannel PCM; Passthrough = bitstream (Pi: ac3,eac3,truehd; no dts) + PCM fallback; StereoPcm = 2ch. Default: Pi Passthrough, Desktop HdmiAuto (an AC-3 bitstream to PipeWire stalls playback — verified).
- The Pi's mpv has no Lua: osc/load-*/ytdl options are set best-effort (ignored only if "option not found").

## Outside my area (for the coordinator)
- ember-app linking: a lib's build script can't set the final binary's rpath; ember-app needs `-Wl,-rpath,/opt/ember/lib` (or LD_LIBRARY_PATH / an ld.so.conf entry on the Pi) and EMBER_MPV_LIB_DIR when cross-building.
- Root README still lists ember-player as a placeholder.
- docs/phase0-pi.md's "decoded frames on the primary plane" claim should be re-checked (see finding).

## Left / hands-on for the owner
1. Pi render-API path inside the real app (needs the DRM backend): try `RenderContext::new_gl` into the GBM surface FBO first; check `sudo cat /sys/kernel/debug/dri/0/state` for which plane carries video and watch for Panfrost faults (`dmesg | grep js fault`).
2. Passthrough by ear/eye: on the Pi run `/opt/ember`-linked playback with `Config::new(Profile::Pi, VideoOutput::Native)` (e.g. extend ember-probe without ao=null) and confirm the soundbar shows "Dolby Audio" for AC-3/E-AC-3.
3. Desktop: `cargo run -p ember-player --example ember-play -- FILE` (Space, arrows, A/S track cycle, Q) to eyeball subtitles and track switching.
4. Live TV against a real Xtream stream (needs credentials; never logged).
- Pi leftovers: ~/player/ember-probe and ~/player/probe.out (no processes left running).
