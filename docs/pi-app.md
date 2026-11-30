# ember-app on the Pi (DRM/KMS backend)

ember-app runs straight on the console of the Orange Pi 3 LTS: DRM/KMS atomic modesetting,
GBM scanout buffers, EGL (loaded at run time through glutin) and GLES 2.0 on Mali-T720 /
Panfrost. There is no X11 and no Wayland. The renderer, UI state and drawing are the same
code as the desktop harness. Only `crates/ember-app/src/kms/` is Pi-specific.

## Build, deploy, run

```sh
tools/pi/cross-build-app.sh          # aarch64 release binary -> build/pi/ember-app (Debian trixie container)
tools/pi/deploy-app.sh               # copy it + ../kodi-skin/design/img to ember@192.168.1.140:~/ember-app
tools/pi/deploy-app.sh run --stats   # ...and (re)start it in the background on the HDMI output
tools/pi/deploy-app.sh stop          # stop it (by PID)
```

`HOST=` and `DIR=` override the target host and directory. A running instance reads
commands from the FIFO `~/ember-app/cmd`, one per line:

```sh
ssh ... 'echo down > ~/ember-app/cmd'                 # any --keys name: up down left right ok back ...
ssh ... 'echo "shot /tmp/screen.png" > ~/ember-app/cmd'  # glReadPixels of the next frame sent to scanout
ssh ... 'echo quit > ~/ember-app/cmd'
```

Log: `~/ember-app/ember-app.log`. `--drm --shot FILE.png` renders one frame offscreen
through GBM/EGL without touching the display, which works headless or while something
else is on screen.

The backend is chosen by `--drm` / `--desktop`. Without either, ember-app picks DRM when
neither `WAYLAND_DISPLAY` nor `DISPLAY` is set. The user needs the `video` group, and no
other DRM master can be running (mpv, kmscube, a compositor).

## Health monitor (live service)

`ember-monitor.timer` (installed and turned on by `install-service.sh` while ember.service is
enabled) samples the running service every 10 min into `~ember/.local/state/ember/monitor.csv`:
RSS/PSS, threads, fds, CPU time, TCP sockets (total, to the Xtream provider, CLOSE-WAIT),
ember.db/WAL size, art cache size, restarts and uptime. One line costs a few /proc reads; past
1 MB the file rotates to `monitor.csv.1`. Read it with:

```sh
ssh ... 'column -s, -t ~/.local/state/ember/monitor.csv | tail -20'
```

The 1 h scripted soak that set the baselines: docs/reports/soak/README.md. `--no-cec` keeps
an ad-hoc test instance off the CEC bus (no address claim, no standby/wake frames).

## Planes on sun4i-drm (H6, DE3 mixer)

Probed on the dev Pi (kernel 6.18.65). All planes can reach CRTC 51, and every zpos is
mutable in the range 0..3:

| Plane | Type | Formats | Default zpos |
|---|---|---|---|
| 33 | Overlay (VI layer) | RGB **and YUV** (NV12, P010, ...) | 0 |
| 39 | Primary (UI layer) | RGB only | 1 |
| 43 | Overlay (UI layer) | RGB only | 2 |
| 47 | Overlay (UI layer) | RGB only | 3 |

"The primary sits above the overlay" (docs/phase0-pi.md) holds only for the VI overlay (33).
The RGB overlays 43 and 47 are already above the primary.

What ember-app does:
- The UI goes on the lowest RGB-only overlay above the primary (43). The rule lives in
  `pick_plane`; `--drm-plane ID` overrides it. Plane 43 is ARGB8888, full screen, and ember-app
  does not change its zpos.
- At modeset every other plane on the CRTC is switched off (`FB_ID=0`, `CRTC_ID=0`),
  including the primary that holds the fbcon console. If the driver refuses an active CRTC
  with no primary, ember-app falls back to a black dumb buffer on the primary, under the UI,
  and logs that it did.
- Only plane 33 accepts NV12/P010, so the primary cannot scan out decoded frames directly.
  The player worker checked debugfs during mpv playback: mpv with `hwdec=v4l2request` does not
  use a video plane at all. The primary's drmprime plane stays at `fb=0`, and the frames are
  GL-composited (EGL dma-buf import) onto the draw plane. So the "video on primary" note in
  phase0-pi.md does not describe what actually happens. The likely Pi path is libmpv's GL
  render API drawing into this same GBM/EGL surface, under the UI, in the same frame. `kms::gpu::Gpu`
  keeps `get_proc_address` and the default framebuffer available for that.

Verified in `/sys/kernel/debug/dri/0/state` while running: plane 39 (primary) has
`crtc=(null) fb=0`, and plane 43 has `crtc-0`, `fb=<ours>` and `size=1920x1080`. sun4i-drm
accepts an active CRTC with the primary off, so the black-primary fallback was not needed.
On exit (SIGTERM) the kernel restores the fbcon console on the primary.

## Display probing

The boot-time EDID read fails behind the soundbar. ember-app does a forced connector probe
at start, as DRM master, which re-runs detect and re-reads the EDID the same way as
`echo detect > /sys/class/drm/card0-HDMI-A-1/status`. If 1920x1080 is still missing it
retries up to 3 times (and through sysfs when running as root). It does the same probe on
every kernel `HOTPLUG=1` uevent, and modesets again (resizing the GBM surface if needed)
when the best mode changes. Mode choice: progressive 1920x1080 closest to 60.000 Hz, else
the sink's preferred mode. 59.94 Hz and 1080i are never picked over 1080p60.

## Event loop

The loop has a single `poll()` on four sources:
- the DRM fd (page-flip events);
- an eventfd (image decodes and keys from other threads);
- a signalfd (SIGINT/SIGTERM/SIGHUP);
- the uevent netlink socket (hotplug).

The poll timeout is the UI's next deadline: the spotlight step or the clock minute.
At most one flip is in flight, but UI frames are pipelined: while flip N waits for its
vblank (and the GPU renders it), frame N+1 is drawn, swapped and queued, then committed the
moment N's flip completes, so an animation's frame period is max(CPU, GPU) instead of the sum
(row scroll went from 30 to 60 fps). Video stays serial (mpv paces its render call and needs
`report_swap` after each flip). The Home spotlight's idle auto-cycle crossfade, when it is
the only thing moving, runs at half rate (one frame per two vblanks) to halve its cost.
`EMBER_KMS=serial` and `EMBER_KMS=fullrate` turn the two off. The uevent socket has a BPF
filter that passes only `change@` messages, so a re-enumerating USB device no longer wakes
the loop. `--stats` logs a flip-interval histogram (`hist`, in vblanks) and the main
thread's CPU split. A frame is drawn only when something changed. Input from other threads enters through
`kms::Remote::key()`, which is the hook for the evdev/CEC crate. Until that crate lands,
stdin lines do the same job.

## Key latency (`EMBER_LATENCY=1`)

SPEC §8.2 times a key press up to the first frame that shows it. With `EMBER_LATENCY=1` the app
stamps every key when it reaches the loop's inbox (FIFO or remote thread). The frame that first
reflects the key carries the stamps to its page flip. The end point is the flip event's kernel
vblank timestamp, so the time the loop takes to read the event is not counted. One line per key
(field list in `crates/ember-app/src/latency.rs`):

```
latency: key=Ok queue 0.1 handle 2.0 wait 0.1 draw 1.7 present 2.8 swap 0.5 flip 23.8 total 31.0 ms (event read +0.1) cpu 1608 MHz at=info:Button(Play)
```

- `cpu`: the CPU clock when the key arrived.
- `at`: where the key went (page, or top layer with its focus or open picker). Scripts can
  check it to make sure they have not drifted.
- A FIFO line `mark LABEL` labels the keys that follow.
- `deploy-app.sh` passes `EMBER_LATENCY`, `EMBER_GPU_TIMING` and the `EMBER_RENDER*` switches
  through.

`EMBER_GPU_TIMING=1` adds the frame's GPU time (glFinish), at the cost of serialising CPU and
GPU. Results and method: docs/reports/latency.md.

## Measurements (dev Pi, 2026-11-29, Home screen, 1920x1080@60)

| What | Result |
|---|---|
| GL | `Mali-T720 (Panfrost) / OpenGL ES 2.0 Mesa 25.0.7`, ARGB8888 GBM surface |
| Render check | `--drm --shot` PNG vs. desktop `--shot`: PSNR 46 dB. The live `shot` readback of the scanout buffer is correct |
| Panfrost faults | none (dmesg has no new `js fault` after start; the old ones are from mpv's default renderer) |
| Idle CPU, Home with spotlight auto-cycling | **0.38 %** of one core over 60 s (37 frames: one 500 ms crossfade every 10 s) |
| Idle CPU, browsing a row (no cycling) | **0.13 %** of one core over 60 s (clock-minute redraws only) |
| RSS | **81 MB** (VmRSS) on Home: **misses the ≤ 80 MB target**. 78 MB already at start, before any image is loaded. 87.7 MB after two rows down and one `shot` readback. Pss_Anon 25 MB, Pss_File 54 MB |
| CPU per frame | 2–9 ms (draw + swap + commit) |
| Commit -> flip | **~105 ms**. With `EMBER_GPU_TIMING=1`, `glFinish` before the swap takes 98–103 ms and the flip then takes 7–11 ms, so the time is GPU rendering |

Notes:
- **Animation frame rate is GPU-bound at about 9 fps.** The GPU runs at a fixed 432 MHz
  (no devfreq). `glFinish` timing shows the cost is in rendering the frame, not in this
  backend's fence or flip path. A guess, not yet profiled: the cause may be the single uber-shader evaluating the rounded-rect coverage for every
  fragment of full-screen quads (backdrop, scrims). Idle CPU is unaffected, but focus moves
  and crossfades will look choppy until the renderer gets a cheap path for plain
  textured/solid quads.
- **RSS:** 42 MB of the 81 MB is `libLLVM.so.19.1` in *private clean* file pages. Debian's
  Mesa links LLVM into libgallium, and loading touches it, even though Panfrost never uses
  it. The kernel can drop those pages under pressure. The app's own anonymous memory is
  about 25 MB. The lean Mesa built without LLVM (`tools/pi/build-mesa.sh`, installed in
  `/opt/ember/mesa`, loaded by `deploy-app.sh` and `ember.service`) removes it: offscreen RSS went
  from 95.5 to 46-47 MB with pixel-identical output (measured; see docs/pi-mesa.md).
- glibc kept freed image-decode buffers in per-thread arenas (RSS was 121 MB). The DRM
  backend now pins `M_MMAP_THRESHOLD` and calls `malloc_trim` after each batch of uploads.
- USB device 5-1 (1915:1025, the 2.4 GHz remote's dongle) re-enumerates every ~1.5 s
  (`usb 5-1: reset full-speed USB device` in dmesg, with its audio interface coming and
  going). Each cycle wakes every uevent listener, this app included. The measurements above
  include that churn.

## Not yet exercised (needs the owner)

- **Cold-boot EDID:** when these tests ran, the connector already listed 1080p, so the
  failed-EDID retry path never ran. Check: reboot with the projector on, do not
  `echo detect`, run `tools/pi/deploy-app.sh run`. The log must say `mode 1920x1080@60`.
- **Hotplug mode change:** only the same-mode branch has run, through a synthetic uevent
  (`echo "change $(cat /proc/sys/kernel/random/uuid) HOTPLUG=1" | sudo tee /sys/class/drm/card0/uevent`).
  Power-cycle the soundbar or projector while the app runs and check that the picture
  comes back.
- **Sink off at start:** the app exits with "no connected display" instead of waiting.
- **Visibility on the projector:** debugfs shows plane 43 scanning out, but nobody has
  looked at the screen yet. If it is black, try `tools/pi/deploy-app.sh run --drm-plane 47`,
  then `--drm-plane 39` (the primary).
