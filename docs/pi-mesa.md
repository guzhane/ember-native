# Lean Mesa for ember on the Pi (/opt/ember/mesa)

Debian trixie's Mesa 25.0.7 links `libLLVM.so.19.1` into its gallium megadriver
(`libgallium-25.0.7-2+deb13u1.so`) for llvmpipe and radeonsi. Panfrost (Mali-T720) never uses
LLVM, but loading the driver costs ember-app ~43 MB of RSS in libLLVM clean pages, which made it
miss the ≤ 80 MB target (SPEC §8, docs/pi-app.md). `tools/pi/build-mesa.sh` builds the same Mesa
version with only Panfrost and no LLVM, installs it in `/opt/ember/mesa`, and only processes started
with its env use it. The system Mesa in /usr is untouched, so Kodi-style tools, kmscube and the
other workers' runs are unaffected.

## Build and install

```
tools/pi/build-mesa.sh                               # -> build/pi/ember-mesa-aarch64.tar.xz (~3.7 MB)
tools/pi/build-mesa.sh --install ember@192.168.1.140 # ...and replace /opt/ember/mesa on the Pi
```

- Debian trixie container (`ember-mesa-xbuild:trixie`, built the first time: ~7 min), cross gcc,
  arm64 libdrm 2.4.124 / glvnd / expat / zlib / zstd. Mesa 25.0.7 tarball pinned by sha256, build
  tree in `target/mesa-lean/build/`. A rebuild takes ~2 min.
- Meson: `-Dllvm=disabled -Dgallium-drivers=panfrost -Dvulkan-drivers= -Dplatforms= -Dgbm=enabled
  -Degl=enabled -Dglvnd=enabled -Dglx=disabled -Dgles2=enabled -Dopengl=true` plus every video, CL,
  VA/VDPAU, tools and tests option off. kmsro (sun4i-drm display + panfrost render) is built
  in with Panfrost. Panfrost in 25.0 needs no mesa-clc or LLVM at build time.
- Installed files: `lib/libgallium-25.0.7.so` (18 MB on disk, no libLLVM dependency),
  `lib/libEGL_mesa.so.0`, `lib/libgbm.so.1`, `lib/gbm/dri_gbm.so`, `share/glvnd/egl_vendor.d/50_mesa.json`
  (rewritten to an absolute library path), `share/drirc.d/`, and `env`. No `lib/dri/` is needed: in
  25.0, EGL and the GBM backend link libgallium directly.
- The library name `libgallium-25.0.7.so` differs from Debian's (`…-2+deb13u1.so`), so the two can
  never be confused.

## Using it: the env (what the systemd service must set)

`/opt/ember/mesa/env`, usable as-is with `EnvironmentFile=`:

```
LD_LIBRARY_PATH=/opt/ember/mesa/lib
__EGL_VENDOR_LIBRARY_FILENAMES=/opt/ember/mesa/share/glvnd/egl_vendor.d/50_mesa.json
GBM_BACKENDS_PATH=/opt/ember/mesa/lib/gbm
```

In the unit (tools/pi/ember.service has it):

```
[Service]
EnvironmentFile=-/opt/ember/mesa/env
```

With the `-`, a Pi without `/opt/ember/mesa` simply runs the app on the system Mesa (more RSS, same
picture) instead of failing.

- `LD_LIBRARY_PATH` makes the app's `DT_NEEDED libgbm.so.1` (and libEGL_mesa's) resolve to the lean
  libgbm. It comes before the binary's RUNPATH (`/opt/ember/lib`), which holds no Mesa libraries, so
  libmpv and FFmpeg still load from `/opt/ember/lib`.
- `__EGL_VENDOR_LIBRARY_FILENAMES` makes glvnd's `libEGL.so.1` (used by glutin/khronos-egl in the app
  and by libmpv) load only the lean `libEGL_mesa.so.0`. `libGLESv2.so.2`/`libGLdispatch` stay glvnd's.
- `GBM_BACKENDS_PATH` is belt and braces: the lean libgbm already defaults to `/opt/ember/mesa/lib/gbm`.
- Shader cache: this Mesa has its own build-id, so its disk cache (`~/.cache/mesa_shader_cache`) is
  separate from the system one. The unit runs as `User=ember`, so `$HOME` is set and writable.
- Don't set the variables by hand without the env file existing: with `__EGL_VENDOR_LIBRARY_FILENAMES`
  pointing at a missing file, glvnd finds no EGL vendor and the app can't start. The `env` file sits
  inside `/opt/ember/mesa`, so `EnvironmentFile=-` keeps the two consistent.
- sudo (Settings -> Power) drops `LD_*`. The variables only matter to processes that load Mesa.
- Manual runs: `env $(cat /opt/ember/mesa/env) ./ember-app …`.
- Check which Mesa a process uses: `grep -o '/[^ ]*libgallium[^ ]*' /proc/PID/maps | sort -u` must
  show `/opt/ember/mesa/lib/libgallium-25.0.7.so` and no `libLLVM`.

## Verification (2026-11-29, offscreen only, no modeset)

Same binary for both runs, built from the working tree at 18:39 (it links libmpv), in `~/mesa-lean`.
Built with the same recipe `tools/pi/cross-build-app.sh` now uses: `EMBER_MPV_LIB_DIR` pointing at
the media tarball's `opt/ember/lib`, plus `-Wl,--allow-shlib-undefined -Wl,-rpath-link,<that dir>`. An earlier run with
integrate's 17:42 build gave the same numbers. Command:
`ember-app --drm --shot X.png --sample --sample-dir img --no-sync --no-sfx --no-report`.
Memory at exit came from an LD_PRELOAD destructor that copies `/proc/self/{status,smaps_rollup,smaps}`.

| | System Mesa (LLVM) | Lean Mesa |
|---|---|---|
| GL string | Mali-T720 (Panfrost) / OpenGL ES 2.0 Mesa 25.0.7 | same |
| VmRSS at exit | **95.5 MB** | **47.4 MB** |
| Pss / Pss_Anon / Pss_File at exit | 63.7 / 29.9 / 33.7 MB | 39.8 / 22.3 / 17.6 MB |
| Largest mappings (Rss) | libLLVM 43.5 MB, libgallium 11.5 MB | libgallium 9.9 MB, no libLLVM |
| VmRSS sampled live during the shot, 2 runs (peak / last) | 148–153 / 94 MB | 99–106 / 46–47 MB |
| Shot image | reference | pixel-identical (AE 0) |

**Measured saving: −48 MB VmRSS on the same binary**, with Pss down 24–47 MB depending on what else
shares the system Mesa. Anonymous memory is also ~7.5 MB lower. That was measured, not explained;
it is probably LLVM's own start-up allocations.

Pss and Private_Clean of the system run depend on what else is running: integrate's app used the
system Mesa at the same time, so the libLLVM pages were shared (Pss 63.7 MB here vs 90.6 MB in an
earlier run while it was stopped). VmRSS doesn't depend on that.

The live on-screen Home RSS of the current build with the lean Mesa is **not measured** (that needs
DRM master). Estimate: integrate's live log showed `rss=125.4MB` with 46.8 MB of textures (real library). Minus ~48 MB that
would be ~77 MB: under 80 MB, but not by much once textures fill. The old pi-display figure (81 MB,
sample library) would become ~33 MB.

### libmpv with the lean Mesa (EGL dma-buf import)

`--shot` doesn't draw video, so a small headless libmpv render-API probe was used
(`target/mesa-lean/probe/mpvprobe.c`, not in the repo): GBM device on `/dev/dri/renderD128` → EGL
(platform GBM, surfaceless context) → GLES2 FBO; mpv `vo=libmpv hwdec=v4l2request gpu-dumb-mode=yes
fbo-format=rgba8 ao=null`. For 8 s it reads back the centre pixel of each frame. This is the same
`RenderContext::new_gl` path ember-player uses.

| File | Mesa | hwdec-current | frames / non-black | decoder drops | VmRSS |
|---|---|---|---|---|---|
| h264-1080p | system | v4l2request | 186 / 186 | 0 | 126.5 MB |
| h264-1080p | lean | v4l2request | 186 / 186 | 0 | 79.2 MB |
| hevc10-1080p | system | v4l2request | 187 / 187 | 0 | 133.2 MB |
| hevc10-1080p | lean | v4l2request | 189 / 189 | 0 | 85.5 MB |

`EGL_EXT_image_dma_buf_import` is present in both. The probe is the evidence for libmpv with the lean
Mesa. `/opt/ember/bin/mpv --vo=null --hwdec=v4l2request-copy` (hevc10: "Using hardware decoding
(v4l2request-copy)") is only a decode sanity check: vo=null never loads EGL or Mesa.
Build the probe: `aarch64-linux-gnu-gcc -O2 -I. -o mpvprobe mpvprobe.c -L. -lmpv -lgbm -lEGL -lGLESv2
-Wl,--allow-shlib-undefined` in `ember-mesa-xbuild:trixie`, with mpv's headers from `/opt/ember/include`,
`gbm.h` from Mesa, and libmpv.so / libgbm.so copied next to it.
With both, mpv warns `FBO format 'rgba8' not found` on GLES2 and falls back. That's not caused by
this Mesa: mpv doesn't know the format on ES 2.0. (ember-player no longer sets it for the render API.)

**Correction (2026-11-30): "non-black" was not enough.** Every hwdec frame in these runs was red, on
both Mesas. The cause was not Mesa but mpv 0.41: on ES 2.0 its only 2-channel format is luminance-alpha,
so the NV12 chroma plane (imported as `GR88`) was sampled `.ra` and Cr read 1.0. `build-media.sh` now
applies `tools/pi/mpv-patches/0001-opengl-es2-texture-rg-formats.patch` (backport from mpv 0.42).
Re-checked on screen through ember-app (`shot` read-back, SMPTE bars, centre of the 7 top bars):

| Source | libmpv | Pixels (white … blue) |
|---|---|---|
| H.264 1080p, hwdec=v4l2request | 0.41 stock | `ff7abe ff7e00 ff4dbb ff4f00 ff00bc ff0000 f000bc` (red) |
| same, system Mesa | 0.41 stock | identical (so not the lean Mesa) |
| same, hwdec=no | 0.41 stock | `bcbebe bebe00 00bebb 00bc00 bc00bc bc0000 0000bc` |
| same, hwdec=v4l2request, lean Mesa | patched | `bcbebe bebe00 00bebb 00bc00 bc00bc bc0000 0000bc` |
| HEVC 10-bit 1080p, hwdec=v4l2request, lean Mesa | patched | `bfbfbf c3b500 00adc1 00a100 cc1ec5 cf1200 000bc7` (= ffmpeg's own decode of the file) |

Same with the OSD shown. `fbo-format`/`gpu-dumb-mode` make no difference. Any future probe should
compare colours against a known source, not count non-black frames.

Kernel log: `journalctl -k --since 18:15` (all of these runs, ~800 lines) has no panfrost /
`js fault` / MMU messages. The last Panfrost faults this boot are from 15:30, mpv's vo=gpu tests
before this work. dmesg alone doesn't cover the whole window: USB resets every 1.5 s wrap its ring buffer.

## Not yet done / hands-on

- On-screen (modeset) run with the lean Mesa: `env $(cat /opt/ember/mesa/env) …ember-app --drm --stats`
  at the projector. Check that the picture is the same, read `rss=` from `--stats` on Home and after
  browsing a few rows, compare it against 80 MB, and check `journalctl -k` for panfrost faults.
- Video on screen through the app with the lean Mesa (the probe covered decode + EGL import + GL
  composite offscreen, not scanout).
- Wired in: `ember.service` has `EnvironmentFile=-/opt/ember/mesa/env`. `install-service.sh --mesa
  build/pi/ember-mesa-aarch64.tar.xz` (or `--push --mesa ...` from the laptop) installs or refreshes
  `/opt/ember/mesa`; it does nothing when the tarball is unchanged (sha256). `deploy-app.sh run` loads the env when
  present, with `--system-mesa` to opt out. `cross-build-app.sh` links libmpv from the media tarball.
