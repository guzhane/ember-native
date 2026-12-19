<p align="center">
  <img src="docs/favicon.svg" alt="Ember logo" width="64" height="64">
</p>

<h1 align="center">Ember</h1>

<p align="center">
  A lightweight, native Rust media center built for the <strong>Orange Pi 3 LTS</strong> (Allwinner H6) and a projector — plus a LAN API server and vanilla <strong>LG webOS</strong> and <strong>Android TV</strong> companion apps.
</p>

<p align="center">
  <strong><a href="https://guzhane.github.io/ember-native/">Project Page & Architecture Overview</a></strong> ·
  <a href="./SPEC.md">Specification</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#running-on-desktop">Run on Desktop</a>
</p>

![Ember Home — Spotlight carousel and Continue watching](docs/screenshots/home.jpg)

> **Note:** Ember is a personal living-room appliance and open-source reference implementation rather than a turnkey consumer package. Everything here runs daily on an Orange Pi 3 LTS (Armbian + lean Mesa + DRM/KMS) and an LG webOS TV, and can be explored on any Linux desktop with `--sample` mode.

---

## Why Native Rust?

Single-board computers like the Allwinner H6 have modest CPUs and Mali-T720 GPUs where Kodi skins, Electron shells, or browser UIs burn idle CPU and memory. Ember replaces the entire stack with a single native binary:

- **Custom batched GLES2 renderer** (`ember-render`) with rounded rects, gradients, Figtree glyph atlas, async image decoding, and an LRU texture cache — zero compositor, direct to DRM/KMS on the Pi.
- **Zero-copy DRM Direct-to-Plane video playback** (`ember-player`) using `libmpv` with V4L2-request hardware decode (`v4l2request-overlay` on hardware video plane) so 1080p/60fps plays smoothly underneath the UI.
- **Offline-first SQLite store** (`ember-data`) with background sync for Jellyfin, Xtream Codes VOD & Live TV (with EPG), Trakt, MDBList ratings, and one-click Bazarr + OpenSubtitles subtitle search.
- **Native appliance ergonomics:** evdev IR/RF remotes + HDMI-CEC wake/standby (`ember-input`), ALSA Felt tap UI sounds with HDMI soundbar keepalive (`ember-sfx`), instant boot splash (`ember-splash`), and a systemd watchdog/monitor.
- **LAN API + LG webOS TV app** (`ember-web`, `webos/`): serves the same Ember experience from the Pi over LAN to a zero-dependency vanilla JS/CSS webOS TV app with custom subtitle overlays.
- **Household profiles and autoplay:** per-profile watch history and My List with an optional PIN lock, plus an Up-next card that counts down and plays the next episode.

---

## Benchmarks

Measured on an **Orange Pi 3 LTS** (Allwinner H6, 2 GB RAM, Armbian, lean LLVM-free Mesa):

| Metric | Measured | Target |
|---|---|---|
| Home idle CPU | **0.16%** browsing · **0.80–0.97%** Spotlight cycling | ≤ 1% |
| Resident memory (RSS) | **~54 MB** | ≤ 80 MB |
| UI frame time | **10–14 ms** GPU · 97% on-vblank row scroll | 60 fps |
| Search / Info lookup | **≤ 6 ms** / **≤ 1 ms** (SQLite FTS) | ≤ 20 / 30 ms |
| 1080p playback CPU | **14.8%** AC-3 passthrough · **22.8–24.2%** AAC 5.1 → AC-3 | ≤ 20% |
| Boot to first frame | **~5.2 s** after kernel start (~7–8 s from power-on on SD) | ≤ 5 s |

---

## Screenshots

| Library Wall | Movie Info |
|---|---|
| ![Ember Library Wall](docs/screenshots/library.jpg) | ![Movie Info](docs/screenshots/info-movie.jpg) |

| TV Show Cast & Episodes | Playback OSD |
|---|---|
| ![TV Show Cast](docs/screenshots/info-show-cast.jpg) | ![Player OSD](docs/screenshots/osd-episode.jpg) |

| Audio & Subtitle Picker | Settings |
|---|---|
| ![Audio Picker](docs/screenshots/osd-audio-picker.jpg) | ![Settings](docs/screenshots/settings.jpg) |

---

## Architecture

Ember is organized as a 10-crate Rust workspace plus vanilla webOS and Android TV clients:

| Crate / Dir | Responsibility |
|---|---|
| `crates/ember-core` | Design tokens, layout geometry, remote key model, spring/tween primitives |
| `crates/ember-render` | Batched GLES2 renderer, rounded rects, rings, gradients, Figtree glyph atlas, async image decode + LRU texture cache |
| `crates/ember-ui` | Screen state machines: Home, Jellyfin, VOD, Live TV, Info, on-screen keyboard, Settings, and playback OSD |
| `crates/ember-data` | TOML config, SQLite store, Jellyfin / Xtream / Trakt / MDBList / Bazarr / OpenSubtitles clients, background sync, EPG |
| `crates/ember-player` | `libmpv` playback, zero-copy DRM Direct-to-Plane overlay, track lists, OSD snapshot |
| `crates/ember-input` | Pi remotes over `evdev` and HDMI-CEC (including wake/standby reconnect) |
| `crates/ember-sfx` | Low-latency Felt tap UI sounds over ALSA + HDMI soundbar keepalive |
| `crates/ember-splash` | Lightweight DRM boot splash shown before the main app takes over |
| `crates/ember-app` | Application shell: screen stack, top menu, data mapping, image pipeline; desktop (`winit`) and Pi (`DRM/KMS`) backends |
| `crates/ember-web` | Pi LAN HTTP API server powering the webOS TV app and LAN browser client |
| `webos/` | Vanilla HTML/CSS/JS LG webOS TV app (`com.ember.tv`) with custom subtitle overlay; also bundled into the Android TV app |
| `android/` | Android TV host (`com.ember.tv`): WebView running the shared `webos/` UI over a native Media3 ExoPlayer surface |

---

## Running on Desktop

Requires Rust (`1.80+`) and system `libmpv`, `libsqlite3`, `libasound2`, and OpenGL/GLES2 development libraries.

```sh
# Run with the built-in sample library (no servers or config required)
cargo run --release -- --sample

# Run against your own config (~/.config/ember/config.toml, see config.example.toml)
cargo run --release -- --no-report

# Render a single 1920x1080 frame offscreen (useful for UI verification)
cargo run --release -- --sample --shot home.png
cargo run --release -- --sample --shot row.png --keys down,down,right

# Play a local file or URL with the OSD
cargo run --release -- --play /path/to/video.mkv

# Run the test suite
cargo test
```

**Desktop keys:** Arrows to navigate, `Enter` = OK, `Esc` = Back, `Space` = Play/Pause, `S` = Stop, `H` = Home, `M` = Menu, `Q` = Quit.

Useful flags: `--no-report` disables Jellyfin playback/watched reporting, `--no-power` turns Reboot/Power Off into log lines, `--no-sync` skips background sync, `--no-cec` skips CEC claiming, and `--stats` logs frame/texture/playback metrics every 5 s.

---

## Orange Pi & webOS Tooling

Cross-build and deployment scripts live under `tools/`:

```sh
# Cross-compile aarch64 binary for Orange Pi 3 LTS
tools/pi/cross-build-app.sh                                   # -> build/pi/ember-app

# Install / update the systemd appliance service on the Pi
tools/pi/install-service.sh --push --bin build/pi/ember-app   # add --enable once

# Cross-compile and install the LAN API server for webOS
tools/pi/cross-build-web.sh
tools/pi/install-web.sh --push --enable

# Package the LG webOS .ipk
tools/webos/package-ipk.sh --server http://<pi-ip>:8097
```

## Android TV

The Android TV app shares the `webos/` UI and plays video through native ExoPlayer. Build a sideloadable APK:

```sh
tools/android/build-apk.sh --server http://<pi-ip>:8097   # -> build/android/ember-tv-<ver>.apk
```

See [docs/android-tv.md](./docs/android-tv.md) for toolchain setup, `adb` install, and the remote key map.

---

## Engineering Docs

| Document | Topic |
|---|---|
| [SPEC.md](./SPEC.md) | Full architecture, visual design tokens, V1 scope, and acceptance criteria |
| [docs/phase0-pi.md](./docs/phase0-pi.md) | Hardware spike: Allwinner H6 V4L2-request decode, display planes, audio, input |
| [docs/pi-app.md](./docs/pi-app.md) | DRM/KMS backend, deployment, and live Pi measurements |
| [docs/pi-boot.md](./docs/pi-boot.md) | `systemd` service, boot trimming, side services, eMMC migration |
| [docs/pi-mesa.md](./docs/pi-mesa.md) | Building lean Mesa without LLVM (`-48 MB` RSS) |
| [docs/audio-passthrough.md](./docs/audio-passthrough.md) | HDMI audio passthrough notes on mainline Linux 6.18 |
| [docs/emmc-install.md](./docs/emmc-install.md) | Installing onto the Pi's eMMC with rollback |
| [docs/webos.md](./docs/webos.md) | `ember-web` LAN API + LG webOS TV app setup and `.ipk` packaging |
| [docs/android-tv.md](./docs/android-tv.md) | Android TV app: native ExoPlayer playback, APK build and install |
| [docs/reports/](./docs/reports/) | Soak test CSVs, latency logs, code reviews, and renderer/player reports |

---

## License

[MIT](./LICENSE)
