# pi-display report: DRM/KMS backend for ember-app

## Headline
- Works on the Pi: atomic modeset to 1920x1080@60 with UI on overlay plane 43 and the primary off, rendered by Mali-T720 (Panfrost), no GPU faults.
- Idle CPU 0.38 % of one core on Home with the spotlight cycling, 0.13 % while browsing: PASS.
- **RSS 81 MB: misses ≤ 80 MB.** 78 MB is already there at start, before any image loads. 42 MB of it is libLLVM private-clean pages that Debian's Mesa touches at load; the app's own anonymous memory is about 25 MB.
- **Animations run at about 9 fps:** `glFinish` takes ~100 ms per 1080p frame. This is GPU render time from ember-render's shaders, not this backend (the flip after it takes 7–11 ms).

## Files (all within my ownership)
- crates/ember-app/Cargo.toml: linux-only deps `drm 0.14`, `gbm 0.18` (drm-support only). Cargo.lock gained drm, drm-ffi, drm-sys, drm-fourcc, gbm, gbm-sys.
- crates/ember-app/src/main.rs: argument parsing and backend choice (`--drm`, `--desktop`, `--drm-card PATH`, `--drm-plane ID`; auto = DRM when neither WAYLAND_DISPLAY nor DISPLAY is set).
- crates/ember-app/src/desktop.rs: the winit/glutin harness moved here unchanged. Desktop `--shot` output is pixel-identical except the clock.
- crates/ember-app/src/kms/{mod,output,gpu,wake}.rs: the DRM backend.
- tools/pi/cross-build-app.sh: Debian trixie container with cross gcc, native gcc, libgbm-dev:arm64, libasound2-dev:arm64 and rustup pinned to the host rustc. Runs as the calling user, target in target/pi-aarch64, output build/pi/ember-app. ALSA verified: pkg-config resolves and `-p ember-sfx` cross-builds.
- tools/pi/deploy-app.sh: `[run ARGS | stop]` copies the binary and ../kodi-skin/design/img to ~/$DIR (default ember-app), starts the app with a stdin FIFO, and stops it by PID. Fonts and icons are compiled in, so no asset copy is needed.
- docs/pi-app.md: usage, plane table, probing, loop design, measurements, hands-on steps.

## Public API / design
- `kms::Remote { key(Key), send(Command) }` is an mpsc sender plus an eventfd wake: the hook for ember-input. `Command = Key | Shot(path) | Quit`. stdin lines feed it today (`down`, `shot /tmp/x.png`, `quit`).
- One `poll()` over: DRM fd (page flips), eventfd (image decodes and keys), signalfd (SIGINT/SIGTERM/SIGHUP), kernel uevent netlink (HOTPLUG=1). Timeout = `App::next_deadline`. One flip in flight, a framebuffer cached per GBM bo, zero frames when idle.
- Output: card found by "has connectors"; forced connector probe as master (equivalent to `echo detect`), with retry plus a sysfs fallback when 1080p is missing; mode = progressive 1920x1080 closest to 60.000 Hz.
- Plane: `pick_plane` chooses the lowest RGB-only overlay above the primary (43). The modeset switches every other plane off, the primary included (fbcon). A black-primary fallback exists but was not needed: sun4i accepts an active CRTC with the primary off.
- Plane facts: 33 = VI overlay (the only YUV plane), zpos 0; 39 = primary, RGB only, zpos 1; 43 and 47 = RGB overlays, zpos 2 and 3. Combined with the player worker's finding, video is best drawn through the libmpv GL render API into this same GBM/EGL surface. `Gpu::get_proc_address` and the default framebuffer are available for that.
- `--drm --shot` renders offscreen through GBM/EGL without a modeset. The `shot` command reads back the live scanout buffer with glReadPixels.
- `--stats` in DRM mode also prints rss, CPU time per frame and commit→flip latency. `EMBER_GPU_TIMING=1` adds glFinish timing.
- glibc tuning: `M_MMAP_THRESHOLD` = 256 KiB plus `malloc_trim` after uploads cut RSS from 121 to 81 MB.

## Verification
- `cargo test -p ember-app`: 14 pass (mode/plane choice, uevent parse, eventfd). `cargo clippy -p ember-app --all-targets` clean.
- Pi `--drm --shot` vs desktop `--shot`: PSNR 46 dB. Live `shot` readback while browsing looked correct.
- debugfs state while running: plane 39 `crtc=(null) fb=0`, plane 43 `crtc-0 fb=ours 1920x1080`. After SIGTERM: primary back on fbcon fb 55.
- /proc/<pid>/stat over 60 s: 0.383 % (Home, 37 frames) and 0.133 % (row 2, clock only). VmRSS 81.2 MB.
- Hotplug: a synthetic uevent led to a reprobe ("Connected, 44 modes"), same mode, so no modeset.
- dmesg: no new panfrost faults (the last fault, at 5601 s, predates these tests).
- The app is stopped. My Pi files are in ~/pi-display.

## Not exercised / hands-on (also in docs/pi-app.md)
1. Look at the projector: `tools/pi/deploy-app.sh run --stats`. Expect the Home screen, then `ssh ... 'echo down > ~/ember-app/cmd'`. If the screen is black: `run --drm-plane 47`, then `--drm-plane 39`.
2. Cold-boot EDID: reboot with the projector on, no `echo detect`, run; the log must say `mode 1920x1080@60`.
3. Hotplug mode change: power-cycle the soundbar or projector while the app runs. The picture should come back.
4. If the sink is off at start, the app exits ("no connected display") instead of waiting.

## Needs changes outside my area
- docs/phase0-pi.md: mark the "Rust GLES2 renderer on DRM/GBM" row done (0.38 % CPU, RSS 81 MB). Fix the plane note: the primary is RGB-only, mpv does not use a video plane, and the UI is on overlay 43.
- README.md: status and a "Running on the Pi" section pointing to docs/pi-app.md.
- ember-render: GPU cost of ~100 ms per 1080p frame on Mali-T720 (probably full-screen quads in the uber-shader). Needs a cheap path for plain textured/solid quads.
- RSS target: either a Mesa build without LLVM, or accept that clean library pages count toward the target.
- Note: the desktop binary now links libgbm.so.1 (present wherever Mesa is). A pre-existing desktop `--shot` bug writes the PNG several times (late ImageReady events); I left it. USB 5-1 (1915:1025 remote dongle) re-enumerates every ~1.5 s, which matters for the ember-input worker.
