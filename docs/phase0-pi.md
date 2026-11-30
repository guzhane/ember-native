# Phase 0: Orange Pi 3 LTS hardware spike (SPEC §7)

Status as of 2026-11-29. Dev system: Armbian 26.11.3 minimal (Debian trixie, kernel 6.18.65-current-sunxi64)
on the SD card, hostname `ember-dev`, user `ember` (key `~/.ssh/id_ember_dev`, passwordless sudo), Ethernet
192.168.1.140. Production LibreELEC lives on the eMMC (`mmcblk2` under Armbian) and boots whenever the SD
card is out. **Never write to `mmcblk2`.**

## Results

| Check | Result |
|---|---|
| Boot from SD, eMMC untouched | Pass |
| HW decode (V4L2 request, Cedrus) 1080p H.264, 1080p HEVC 10-bit, 4K HEVC 10-bit | Pass: 0 dropped frames. mpv 22–58% of one core (≈6–15% of the quad core) incl. demux and audio |
| Zero-copy display (no CPU copy of decoded frames) | Pass: mpv imports the V4L2 buffers into GL as EGL dma-bufs and composites them; they are **not** scanned out on their own plane (see below) |
| AC-3 / E-AC-3 passthrough to the Grundig DSB 5000 | Pass (soundbar shows "Dolby Audio") |
| E-AC-3 JOC (Atmos in DD+, most Jellyfin/streaming Atmos) | Passes: the bitstream reaches the soundbar byte-identical (2 ch, 192 kHz IEC 61937). The soundbar's Atmos indicator has not been checked yet: no JOC sample tested |
| TrueHD / Atmos (MAT) passthrough | **Not possible on 6.18**: dw-hdmi I2S has no HBR mode and sun4i-i2s drives one of four data lines. Needs LibreELEC's IEC958/HBR/multi-lane patches (0500–0502). Until then TrueHD is decoded and re-encoded to AC-3 5.1 (docs/audio-passthrough.md) |
| Multichannel LPCM (3–8 ch) | **Broken on 6.18** (same single data line): at most 2 channels survive. ember-player never sends it: decoded multichannel audio is re-encoded to AC-3 5.1 (`af=lavcac3enc`) |
| DTS | The soundbar's EDID lists no DTS: decoded and re-encoded to AC-3 5.1 |
| TV remote over HDMI-CEC | Pass |
| 2.4 GHz USB remote (evdev) | Pass |
| Rust GLES2 renderer on DRM/GBM, idle CPU ≤ 1% | Pass: 0.38 % of one core on Home, 0.13 % browsing (docs/pi-app.md). RSS 81 MB, 42 MB of it Mesa libLLVM clean pages. Animations GPU-bound at ~100 ms/frame: being optimised |
| Real Jellyfin file, Trex live stream | Credentials are on the dev Pi now (`~/.config/ember/config.toml`, generated read-only from the LibreELEC install); playback check pending |

## Display chain

Pi HDMI → Grundig DSB 5000 soundbar → projector. The projector is 1080p only (VIC 16/31/32: 1080p60/50/24).
The soundbar's EDID audio: LPCM 2ch and 8ch up to 192 kHz, AC-3 5.1, E-AC-3 7.1 with JOC (Atmos), MAT/TrueHD
7.1. **No DTS.**

**The boot-time EDID read fails** (0 bytes, fallback modes up to 1024x768, CEC address f.f.f.f). A reprobe
fixes it: `echo detect | sudo tee /sys/class/drm/card0-HDMI-A-1/status`. The app's DRM backend must reprobe
at start and on hotplug instead of trusting the boot read.

## Media stack (`/opt/ember`)

Upstream FFmpeg and mpv still lack V4L2-request, so: FFmpeg 9.0.2 + LibreELEC's Allwinner patches, and
mpv 0.41.0 + mpv PR #14690. mpv 0.42 needs libplacebo ≥ 7.387 and trixie has 7.349. All pins are in
`tools/pi/build-media.sh`. Build on the laptop: `tools/pi/cross-build-media.sh --install ember@192.168.1.140`
(about 3 min; a native build on the Pi throttles at 85 °C and takes over an hour).

Pi runtime packages beyond the minimal image: `libgl1-mesa-dri libegl1 libgles2 libgbm1 libdisplay-info2`
plus the libraries listed in `build-media.sh`. Diagnostics: `v4l-utils evtest edid-decode kmscube`.

## GPU: Mali-T720 / Panfrost (Mesa 25.0.7)

- **OpenGL ES 2.0 only.** kmscube runs with no faults.
- mpv's default `vo=gpu` renderer (rgba16f FBO, advanced scalers) makes Panfrost fault on every frame
  (`js fault … INSTR_INVALID_PC` in dmesg) and shows black. `--gpu-dumb-mode=yes --fbo-format=rgba8` fixes it.
  (On ES 2.0 mpv knows no `rgba8` FBO format and warns; dumb mode is what matters. ember-player sets
  `fbo-format` only for `vo=gpu`, not for the render API.)
- **GPU budget for video (measured 2026-11-30, docs/reports/video-osd-drops.md):**
  - One full-screen 1080p pass costs ~15 ms; the GPU clock is a fixed 432 MHz, with no devfreq. mpv's
    own timer for its single "color conversion + output to screen" pass: 15.1 ms with hwdec, 17.9 ms
    with software decode.
  - mpv's dithering added ~7 ms, so ember-player sets `dither-depth=no`.
  - The OSD over video costs 7–10 ms, mostly a fixed framebuffer reload and writeback.
  - Result on the GL path: ≤ 30 fps plays with 0 drops even with the OSD shown; 50/60 fps shows at
    30 fps with ~20 drops/s.
  - The direct-plane alternative (NV12 on plane 33 under the UI plane) works with standalone mpv
    (`--gpu-hwdec-interop=v4l2request-overlay --drm-drmprime-video-plane=0 --drm-draw-plane=2`). It is
    the post-V1 fix (SPEC §5.6).
- **Colours (corrected 2026-11-30):** with stock mpv 0.41 every hwdec frame was red. The EGL dma-buf
  interop imports NV12 chroma as `GR88` (an RG texture), but mpv 0.41's ES 2.0 format table has no 2-channel
  format except luminance-alpha, so the shader read Cr from `.a` (= 1.0). Phase 0 only checked that frames
  were non-black. `build-media.sh` now applies `tools/pi/mpv-patches/0001-opengl-es2-texture-rg-formats.patch`
  (backport from mpv 0.42: ES 2.0 `r`/`rg` formats with `GL_EXT_texture_rg`). Check colours with SMPTE bars,
  not just "non-black": see docs/pi-mesa.md.
- **Planes (corrected after measuring):** the primary plane is RGB-only and mpv does not scan decoded frames
  out on a plane of their own. DRM debugfs during playback shows the drmprime video plane with `fb=0`: mpv
  imports the V4L2 buffers as EGL dma-bufs and composites them with GL onto its draw plane (still no CPU
  copy; 14–36 % of one core, 0 drops). ember-native therefore draws everything on one RGB overlay plane
  (plane 43, primary off; docs/pi-app.md) and renders video under the UI in the same frame through libmpv's
  GL render API (`RenderContext::new_gl` in ember-player). `MPV_RENDER_PARAM_DRM_DISPLAY_V2` is not needed.
  The `--drm-draw-plane=overlay --drm-drmprime-video-plane=primary` flags below are what made standalone mpv
  show a picture, not proof of plane scanout.

Working mpv invocation (`tools/pi/playtest.sh`):

```
/opt/ember/bin/mpv --vo=gpu --gpu-context=drm --hwdec=v4l2request \
  --drm-draw-plane=overlay --drm-drmprime-video-plane=primary --gpu-dumb-mode=yes --fbo-format=rgba8 \
  --audio-device=alsa/ember_hdmi --audio-spdif=ac3,eac3 --af=lavcac3enc FILE
```

## Audio

The HDMI PCM (`sun9i-hdmi`, dw-hdmi I2S) accepts S16/S24/S32, 2 to 8 channels, 32 to 192 kHz, with no
IEC958 subframe format. Passthrough works through `/etc/asound.conf` (`tools/pi/asound.conf`). It defines
`ember_hdmi`: the raw hw PCM plus a hook that writes mpv's AES0..3 channel-status bytes to the card's
`IEC958 Playback Default` control. On this kernel the hook takes effect too late to mark the stream as
non-audio: the soundbar detects AC-3/E-AC-3 on its own (details in docs/audio-passthrough.md).

What reaches the soundbar, per ember-player audio mode (verified on the Pi with `ember-probe --audio MODE`;
the reference with register dumps is docs/audio-passthrough.md):

| Source | Passthrough (Pi default) | HDMI Auto | Stereo PCM |
|---|---|---|---|
| AC-3, E-AC-3 (incl. Atmos JOC) | bitstream as-is | decoded, re-encoded to AC-3 5.1 (Atmos lost) | stereo PCM |
| TrueHD, DTS, FLAC/AAC/LPCM 5.1/7.1 | decoded, re-encoded to AC-3 5.1 640k | same | stereo PCM |
| Stereo/mono sources | PCM | PCM | PCM |

mpv options: Passthrough = `audio-spdif=ac3,eac3`, `af=lavcac3enc=tospdif=yes:bitrate=640:minch=3`,
`audio-channels=auto`. HDMI Auto = the same without `audio-spdif`. Stereo PCM = `audio-channels=stereo`, no
filter. No mode bitstreams `truehd` (no HBR) or `dts` (not in the EDID), and none opens the HDMI PCM with more
than 2 channels.

## Input

| Remote | Device | Keys |
|---|---|---|
| TV remote | HDMI-CEC `/dev/cec0`, also an evdev device named `dw_hdmi` (rc-cec keymap) | up/down/left/right/select arrive as `KEY_*` |
| 2.4 GHz USB air-mouse ("XING WEI 2.4G", 1915:1025) | keyboard, mouse and consumer-control evdev nodes | arrows = `KEY_UP/DOWN/LEFT/RIGHT`, **OK = `BTN_LEFT`**, **Back = `BTN_RIGHT`** (mouse node), Menu = `KEY_COMPOSE`, Play/Pause = `KEY_PLAYPAUSE` (consumer node). Home was not seen. |

For the evdev backend:
- Grab the remote's nodes (`EVIOCGRAB`), or keys also reach the root console on tty1.
- Mask `EV_REL` (`EVIOCSMASK`), so the air-mouse gyro doesn't wake the app while the remote moves.
- To claim the TV remote, announce active source (physical address 1.1.0.0 behind the soundbar).

## Gotchas

- `pkill -f <pattern>` over ssh kills your own ssh shell when the pattern is in its command line. Kill by PID.
- `evtest | grep` never matches live: evtest's stdout is block-buffered in a pipe.
- The SoC reaches 85 °C and throttles (1.32 of 1.61 GHz) under a sustained 4-core load.
