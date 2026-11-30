# ember-native

A lightweight, native Rust media center client built for the **Orange Pi 3 LTS** (Allwinner H6) and a projector, bringing full **Ember** UI/UX parity without Kodi's XML/Python overhead.

- **Specification:** See [SPEC.md](./SPEC.md) for the full architecture, visual design tokens, V1 feature parity scope, hardware-decode spike, and acceptance criteria.
- **Visual reference:** Derived from the approved Ember design (`../kodi-skin/design/index.html` and `skin.ember/`).

## Status

V1 runs end to end on the desktop and as the appliance on the dev Pi (Armbian SD, `ember.service`): Home
(Spotlight, My List, Continue watching, Trending/New rows), Jellyfin, Trex and Live TV pages, Info with
cast and logos, the keyboard, Settings and the playback OSD, on real data with background sync and the EPG,
libmpv playback under the UI (V4L2-request hardware decode), both remotes (evdev + HDMI-CEC) and UI sounds.
Leaving playback always stops it (no background audio, provider connection closed).

Measured on the Pi (lean Mesa, 2026-11-29/30):

| | Result | SPEC target |
|---|---|---|
| Home idle CPU | 0.16 % browsing, 0.80-0.97 % with the spotlight cycling | ≤ 1 % |
| RSS | ~54 MB | ≤ 80 MB |
| Animation | ~10-14 ms GPU per frame; row scroll 97 % on-vblank | 60 fps |
| Trex search / Info lookup | ≤ 6 ms / ≤ 1 ms | ≤ 20 / 30 ms |
| Video frame rate | 0 drops at 23.976–30 fps, OSD shown or hidden; 50/60 fps shows at 30 fps (~20 drops/s, A/V stays in sync): GL path limit, direct video plane is post-V1 (SPEC §5.6) | smooth playback |
| 1080p playback CPU | 14.8 % AC-3 passthrough; 22.8-24.2 % AAC 5.1 (re-encoded to AC-3) | ≤ 20 % |
| Boot to first frame | ~5.2 s after kernel start, ~7-8 s from power-on on the SD | ≤ 5 s (eMMC + bootdelay 0 expected to reach it) |

Open: AAC 5.1 playback CPU, the power-on boot target (eMMC install, `docs/emmc-install.md`), TrueHD/Atmos
passthrough (post-V1, `docs/audio-passthrough.md`), Trakt device login, and the owner's hands-on checks
(both remotes, passthrough by ear, Settings power menu, Jellyfin reporting).

| Crate | What |
|---|---|
| `ember-core` | Design tokens (from `skin.ember/colors/defaults.xml`), geometry, remote keys, tweens |
| `ember-render` | Batched GLES2 renderer: rounded rects, rings, gradients, Figtree glyph atlas, async image decode + LRU texture cache |
| `ember-ui` | The V1 screens beyond Home (Jellyfin, Trex, Live TV, Info, keyboard, Settings, OSD) as `Screen`s |
| `ember-data` | Config, SQLite store, Jellyfin / Xtream / Trakt / MDBList clients, background sync, EPG |
| `ember-player` | libmpv playback, track lists, OSD snapshot, `mpv_render_context` video |
| `ember-input`, `ember-sfx` | Pi remotes (evdev + CEC), Felt tap UI sounds over ALSA |
| `ember-app` | The shell: screen stack + top menu, data mapping, playback, image downloads; desktop (winit) and Pi (DRM/KMS) backends |

## Running (desktop)

```sh
cargo run --release -- --no-report       # window on real data (~/.config/ember/config.toml); arrows, Enter = OK,
                                         # Esc = Back, Space = Play/Pause, S = Stop, H = Home, M = Menu, Q = quit
cargo run --release -- --sample          # the mockup library instead (also used when nothing is configured)
cargo run --release -- --stats           # frames, texture memory and playback state every 5 s
cargo run --release -- --shot home.png   # render one 1920x1080 frame offscreen and exit
cargo run --release -- --shot row.png --keys down,down,right   # ...after scripted key presses
cargo run --release -- --play FILE       # play a file/URL with the OSD (video path debugging)
cargo test
```

`--no-report` disables every Jellyfin playback/watched report (use it for tests), `--no-power` turns
Reboot / Power Off / Restart into log lines, `--no-sync` and `--no-sfx` do what they say. Both backends also
read commands on stdin, one per line: a key name, `shot FILE.png` (read back the frame on screen, video
included) or `quit`. Sample art is read from `../kodi-skin/design/img`; `--sample-dir DIR` points elsewhere.
## Pi

```sh
tools/pi/cross-build-app.sh                                   # -> build/pi/ember-app (aarch64)
tools/pi/install-service.sh --push --bin build/pi/ember-app   # install/refresh the service (add --enable once)
tools/pi/deploy-app.sh run --no-report                        # ad-hoc run instead (stops the service first)
```

| Doc | What |
|---|---|
| `docs/phase0-pi.md` | Hardware spike: decode, display planes, audio, input |
| `docs/pi-app.md` | DRM backend, deploy, measurements |
| `docs/pi-boot.md` | systemd service, boot trimming, side services, moving to the eMMC |
| `docs/pi-mesa.md` | Lean Mesa without LLVM (-48 MB RSS) |
| `docs/audio-passthrough.md` | What passes through on kernel 6.18 and the owner's listening checklist |
| `docs/emmc-install.md` | Installing onto the eMMC, rollback from the backup |
| `docs/reports/` | Worker reports: review findings, integration, performance, screens |
