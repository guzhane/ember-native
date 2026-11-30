# video-color: red video on the Pi (2026-11-30)

## Result

- **Root cause:** mpv 0.41 on OpenGL ES 2.0, not Mesa and not ember. mpv's EGL dma-buf interop
  imports the NV12 chroma plane as `DRM_FORMAT_GR88` (an RG texture; the interop already requires
  `GL_EXT_texture_rg`). mpv 0.41's ES 2.0 format table has no 2-channel format other than `la`
  (luminance-alpha), so the shader swizzle is `raaa` and Cr is read from `.a`, which is 1.0. The result
  is R saturated, G lowered, B correct, on every hwdec frame (VOD, Jellyfin, Live).
  Software decode was always correct.
- **Fix:** `tools/pi/mpv-patches/0001-opengl-es2-texture-rg-formats.patch`, a backport of mpv 0.42.0's
  `F_ES2RG`/`F_GL2RG` `r`/`rg` formats (formats.c/h). `tools/pi/build-media.sh` applies every
  `mpv-patches/*.patch` after the PR #14690 commits.
- **Deployed:** only `libmpv.so.2.5.0` was replaced in `/opt/ember/lib` on the Pi (sha256 `abdc4ae8…`).
  The FFmpeg sources are unchanged, so the FFmpeg libraries were left alone. Backup:
  `/opt/ember/lib/libmpv.so.2.5.0.pre-es2rg` (sha256 `0340afc0…`). The rebuilt tarball is now
  `build/pi/ember-media-aarch64.tar.xz`; the old one is `target/video-color/ember-media-aarch64.pre-es2rg.tar.xz`.
  ember.service was restarted and maps `/opt/ember/lib/libmpv.so.2.5.0` (the patched file).
- **ember-player:** `fbo-format=rgba8` is now set only for `VideoOutput::Native` (mpv's own `vo=gpu`).
  On the render API it did nothing except log `FBO format 'rgba8' not found`. `gpu-dumb-mode=yes` stays
  (mpv turns dumb mode on by itself anyway: "High bit depth FBOs unsupported"). The desktop profile never
  set the option. Tests: `cargo test -p ember-player` (19 + 13 pass), clippy clean.
  **The installed service binary was NOT replaced.** `build/pi/ember-app` was built from the shared tree,
  which includes other workers' changes, so the warning stays until the next normal deploy.

## Evidence (ember-app `shot` read-back of the scanned-out frame, 1920x1080)

The pixel values are the centres of the 7 top SMPTE bars (white, yellow, cyan, green, magenta, red, blue).
The test files were made with `ffmpeg -f lavfi smptebars`, H.264 yuv420p and HEVC yuv420p10le, BT.709 tags.

| Run | Pixels |
|---|---|
| ffmpeg reference, H.264 file | `bbbdbd bdbb00 00bdbb 00ba00 bb00bc bb0000 0000bb` |
| before: lean Mesa, hwdec | `ff7abe ff7e00 ff4dbb ff4f00 ff00bc ff0000 f000bc` |
| before: system Mesa, hwdec | identical, so not the lean Mesa |
| before: `fbo-format=auto` / `gpu-dumb-mode=no` | identical, so not the options |
| before: `hwdec=no` | `bcbebe bebe00 00bebb 00bc00 bc00bc bc0000 0000bc` |
| after: H.264, hwdec=v4l2request, OSD hidden / shown | `bcbebe bebe00 00bebb 00bc00 bc00bc bc0000 0000bc` |
| ffmpeg reference, HEVC10 file | `bfbfbf c3b500 00adc1 00a100 cd1ec5 d01200 000cc8` |
| before: HEVC10, hwdec | `ff7bbf ff7800 ff3cc1 ff3800 ff00c5 ff0000 f900c7` |
| after: HEVC10, hwdec=v4l2request, OSD hidden / shown | `bfbfbf c3b500 00adc1 00a100 cc1ec5 cf1200 000bc7` |

The numbers fit the diagnosis: with Cr = 1.0, white should give G ≈ 0x7b (measured 0x7a) and black
R ≈ 0xe3 (measured 0xe0).

## "Square image" (owner report): not a bug

- Jellyfin "Zack Snyder's Justice League" is 1440x1080 HEVC10, 4:3 (the cut is a 1.33:1 film).
  Trex "Primetime" (2181450) is 1620x1080 H.264, 3:2, square pixels. Both are pillarboxed as they should be.
- Edges of the non-black picture area in the read-backs:
  - 16:9: full frame
  - 2.39:1 (1920x804): rows 138–941
  - 4:3 (1440x1080): cols 240–1679
  - 3:2 (1620x1080): cols 150–1769
  - anamorphic 1440x1080 SAR 4:3 and 720x576 SAR 64:45: full frame
  - with the OSD shown: same video edges
- A Jellyfin episode started from the UI (not `--play`) was also correct: colours, plus its own letterbox
  at rows 62–993. ember sets no aspect, zoom or panscan options.

## Playback cost (same before and after the fix)

- HEVC10 1080p: proc-cpu 20.6–21.2 % (old libmpv) vs 21.2–21.4 % (patched).
- H.264 bars: about 15.5 % with either lib.
- `hwdec-current` = v4l2request in every hwdec run. Decoder drops 0.
- **OSD hidden:** vo drops stop after a startup burst of 9–20 frames (old lib: the same). The frame
  cadence is 2v/3v alternating, which is right for 23.976 fps.
- **OSD visible: the 0-drops criterion is NOT met, and it was not met before the fix either.**
  - Every frame takes 3 vblanks (hist 3v = 100 %), so about 4 vo drops/s. Old lib by pos 24 s: 62 drops;
    patched: 66.
  - `EMBER_GPU_TIMING=1` shows glFinish 29.1 ms/frame with the OSD shown, against 0.6–0.7 ms hidden.
    The OSD pass over video is GPU-bound on the Mali-T720, and together with mpv's frame it doesn't fit
    in 41.7 ms. That is a separate performance task (ember-render / OSD drawing). It is not touched here.

## Not exercised / hands-on for the owner

- Live TV and subtitles were not tested on the Pi after the patch. Subtitles use mpv's own formats, and
  the backport changes format choice on ES 2.0. Check one Live channel and one subtitled file at the projector.
- Software decode with the patched lib (`hwdec=no`, H.264 bars): `bcbebe bebe00 00bebb 00bc00 bc00bc bc0000 0000bc`, unchanged.
- 4K HEVC10: hwdec=v4l2request with correct geometry, but 38 vo drops in the first 9 s (not investigated).
- Side effect: the UI test playback at 11:19 (+03) added a local `watch_history` row (episode 1643864,
  position 94 of 2501 s). `--no-report` covers only Jellyfin reporting, not the local history. The DB was
  not edited.
