# video-color: dropped frames with the OSD shown (2026-11-30)

## Result

- **Fixed for 23.976/24/25 fps: 0 vo drops with the OSD kept on screen**, for H.264 and HEVC10 1080p.
  The fix is `dither-depth=no` in ember-player's Pi profile (`options.rs`).
- **Not fixed: 1080p50 (and any frame rate above ~30 fps) drops about 20 frames/s, even with the OSD
  hidden**, with or without dithering. On this GPU a full-screen 1080p pass costs about 15 ms, so
  compositing video through GL can't run at 50 fps. Fixing it needs the zero-copy video plane (below).

## What was measured (Pi, ember-app `--stats`, `EMBER_GPU_TIMING=1`)

The new diagnostics split the frame's GPU time into the part before mpv's pass and the part after it.

| Case | mpv render call (wall) | GPU after mpv's pass | GPU after the UI pass | vblanks per frame | vo drops |
|---|---|---|---|---|---|
| HEVC10 23.976, OSD shown, dither auto (before) | 3.6 ms | 21.6 ms | 9.6 ms | 3v 100 % | ~4/s |
| same, UI pass skipped (`EMBER_RENDER=filter=0`) | 30.9 ms | 0.6 ms | 0.5 ms | 2v/3v | 0 |
| same, scrims only (`filter=1`) / glyphs only (`filter=4`) | – | 21.6 ms | 8.7 / 7.2 ms | 3v | ~4/s |
| HEVC10 23.976, OSD shown, `dither-depth=no` | 19.5 ms | 1.9 ms | 10.3 ms | 2v/3v | **0** |
| H.264 25 / HEVC10 25, OSD shown, dither no | 19.1 ms | 1.7 ms | 10.4 ms | 2v 60 % / 3v 40 % | **0** |
| H.264 50, OSD shown, dither no | 3.8 ms | 14.7 ms | 9.4 ms | 2v 100 % | ~20/s |
| H.264 50 / HEVC10 50, OSD hidden, dither auto or no | – | – | – | 2v 100 % | ~20/s |

How to read the table:

- mpv waits for the GPU inside its own render call when there is time to spare. Its GPU cost therefore
  shows up either as the render call's wall time or in "GPU after mpv's pass".
- Standalone mpv (`vo=gpu`, DRM, same options) has GL timer queries. It reports one pass,
  "color conversion + output to screen": **15.1 ms with hwdec and 17.9 ms with software decode**. The
  shader is two texture reads and a 3x3 matrix. So the cost is the GPU's fill/bandwidth for one 1080p
  pass at a fixed 432 MHz (there is no devfreq), not the dma-buf import.
- The OSD pass costs 7–10 ms whatever it draws: a glyph-only pass costs nearly as much as the full OSD.
  That is mostly the full-framebuffer reload and writeback, so caching the OSD into a texture or using
  cheaper scrims would save little.

Read-back checks:

- OSD fidelity: same paused 2.39:1 frame, dither auto vs no. The OSD-only regions (letterbox scrim,
  button row) are identical (PSNR ∞). The video area differs only by dither noise (54.9 dB). The band
  under the time label and progress bar is 34.2 dB because those moved between the two runs.
- Colour bars with dither off: `bfbfbf c3b400 00adc1 00a100 cd1ec5 d01200 000cc7`, against the
  reference `bfbfbf c3b500 00adc1 00a100 cd1ec5 d01200 000cc8`.

## The zero-copy plane (not done; needs a decision)

- Standalone mpv run: `--hwdec=v4l2request --gpu-hwdec-interop=v4l2request-overlay
  --drm-drmprime-video-plane=0 --drm-draw-plane=2`. DRM debugfs then shows the decoded **NV12 buffer
  scanned out directly on plane 33** (z0, the only YUV plane), with the AR24 draw plane 43 above it, at
  ~17 % CPU.
- In ember, mpv would add plane 33's properties to a libdrm `drmModeAtomicReq` during render
  (`MPV_RENDER_PARAM_DRM_DISPLAY_V2`; `RenderContext::new_drm` already exists). ember's KMS output
  (drm-rs `AtomicModeReq`) would have to commit that libdrm request, with its own plane-43 properties
  added. During playback the UI plane would be cleared to transparent, and the OSD drawn with alpha.

## Files

- `crates/ember-player/src/options.rs`: `dither-depth=no` for the Pi profile, and a test for it.
- `crates/ember-app/src/kms/mod.rs`: the `EMBER_GPU_TIMING` split (before video, after video, mpv render
  wall time).
- `crates/ember-app/src/playback.rs`: `EMBER_STATS_PROPS=a,b` logs those mpv properties in `--stats`.
- `crates/ember-render`: `EMBER_RENDER=filter=N`, which draws only some programs over video (diagnostics).
- Deployed: `/opt/ember/bin/ember-app` (12:26), ember.service restarted. It no longer sets `fbo-format`
  for the render API.

## Real content (2026-11-30, ffprobe from the Pi; bitrate not reported for live TS)

| Live channel | codec | size | fps | scan |
|---|---|---|---|---|
| BEIN SPORTS 1 | hevc Main | 1920x1080 | 30/1 | (not reported) |
| BEIN SPORTS 2 | h264 High | 1920x1080 | 50/1 | progressive |
| BEIN SPORTS 3 HD | h264 High | 1920x1080 | 50/1 | progressive |
| BEIN SPORTS 5 + FHD | h264 High | 1920x1080 | 50/1 | progressive |
| BEIN SPORTS HABER FHD | error: ***/live/***/***/913461.ts: Server returned 5XX Server Error | | | |
| TABII SPORT 1 ᴿᴬᵂ | h264 High | 1920x1080 | 25/1 | progressive |
| TABII SPORT 2 ᴿᴬᵂ | h264 High | 1920x1080 | 25/1 | progressive |
| TABII SPORT 3 ᴿᴬᵂ | h264 High | 1920x1080 | 25/1 | progressive |
| S-SPORT HD | h264 Main | 1920x1080 | 50/1 | progressive |
| S-SPORT 2 HD | h264 High | 1920x1080 | 50/1 | progressive |
| TIVIBUSPOR 1 4K | h264 Main | 1280x720 | 25/1 | progressive |
| SPOR SMART 4K | h264 High | 1920x1080 | 25/1 | progressive |
| TRT 1 HD | h264 Main | 1280x720 | 25/1 | progressive |
| TRT SPOR HD | h264 High | 1920x1080 | 25/1 | progressive |
| A SPOR HD | h264 Main | 1920x1080 | 25/1 | progressive |
| TV 8.5 4K | h264 Main | 1280x720 | 25/1 | progressive |
| BEIN SPORTS 1 4K | hevc Main | 3840x2160 | 25/1 | (not reported) |
| BEIN SPORTS 1 FHD | h264 Main | 1920x1080 | 25/1 | progressive |
| BEIN SPORTS MAX 1 HD 720 | h264 High | 1920x1080 | 50/1 | progressive |
| BEIN SPORTS MAX 1 HD 1080 | h264 High | 1920x1080 | 50/1 | progressive |
| TABII SPORT 4 ᴿᴬᵂ | h264 High | 1920x1080 | 25/1 | progressive |
| TRT 4K | hevc Main 10 | 3840x2160 | 50/1 | (not reported) |
| Connection to 192.168.1.140 closed by remote host. | error:  | | | |
| TRT SPOR 4K | h264 High | 1920x1080 | 25/1 | progressive |
| TRT SPOR YILDIZ | h264 High | 1920x1080 | 25/1 | progressive |
| A SPOR 4K | hevc Main | 3840x2160 | 25/1 | (not reported) |
| EUROSPORT 1 HD | h264 High | 1920x1080 | 25/1 | progressive |
| E-X-X-E-N SPOR 1 HD | h264 High | 1920x1080 | 30/1 | progressive |
| S SPORT PLUS+ | h264 High | 1920x1080 | 25/1 | progressive |
| NBA TV 4K | h264 High | 1280x720 | 60000/1001 | progressive |
| TRT HABER HD | error: ***/live/***/***/912886.ts: Server returned 5XX Server Error | | | |
| HABERTURK 4K | hevc Main | 3840x2160 | 25/1 | (not reported) |
| NTV HD | h264 Main | 1920x1080 | 25/1 | progressive |
| BEIN MOVIES PREMIERE HD | h264 High | 1920x1080 | 30/1 | progressive |

Favourites are the first 16 rows; the rest are extra channels from the curated groups.

- **Jellyfin (302 movies/episodes, from the API):** almost all 23.976/24/25 fps H.264 or HEVC10. The
  exceptions are 12 **AV1 1080p50** items (e.g. "Davaro", "Çiçek Abbas") and AV1 1080p25/30. AV1 is not
  hardware-decoded on the H6, so those are CPU-bound as well.
- **Trex VOD, 7 newest EN titles:** all H.264 at 23.976/24/25 fps, 1920x800–1080, ~2.6 Mb/s.

## Decision and graceful degradation (2026-11-30)

- **Decision:** the owner chose B. V1 ships with the GL path; the direct video plane is post-V1
  (documented in SPEC §5.6, docs/phase0-pi.md and the README table).
- **1080p50 H.264 with a silent AAC track, real ALSA HDMI path, OSD hidden, 34 s:**
  - Video: a steady 20 vo drops/s (95–100 per 5 s window), 0 decoder drops, 0 delayed frames.
  - Sync: `avsync` ~0 (1e-14 s), `total-avsync-change` −0.02 ms.
  - Audio: `current-ao=alsa`, 0 underrun/xrun lines in the log.
  - mpv settings: `video-sync=audio` and `framedrop=vo`, mpv's defaults, left as they are.
  - The picture runs at an even 30 fps: frames drop, but audio and sync are unaffected.
- **AV1:** Jellyfin AV1 1080p50 items ("Davaro", "Çiçek Abbas", …) are software-decoded (the H6 has no
  AV1 hardware decoder) and won't be smooth at 50 fps.
