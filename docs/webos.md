# Ember on LG webOS (backed by the Orange Pi)

Ember can run natively on an LG webOS TV while using the Orange Pi as a lightweight backend.
Instead of re-implementing Xtream/Jellyfin sync, SQLite indexing, artwork caching or secret
storage on the TV, the Pi runs a small HTTP/JSON side-service (`ember-web`) that reads the
same Ember database and config, and the TV runs a lean, zero-dependency Vanilla HTML/CSS/JS
webOS app (`.ipk`).

## Architecture

```
┌───────────────────────────┐        HTTP/JSON + art proxy        ┌──────────────────────────────┐
│  LG webOS TV              │ ◄─────────────────────────────────► │  Orange Pi (ember-web :8097) │
│  com.ember.tv (.ipk)      │                                     │  • ember_side.slice (low pri)│
│  • Vanilla JS + CSS       │                                     │  • Starts 30 s after boot    │
│  • Remote D-pad nav       │   direct / HLS video stream         │  • Shares Ember SQLite DB    │
│  • Native HTML5 <video>   │ ◄──────────────────────────────►    │  • Serves /usr/share/ember/  │
└───────────────────────────┘   (Jellyfin / IPTV / Pi proxy)      │    web to LAN browsers too   │
                                                                  └──────────────────────────────┘
```

- **Pi side-service (`ember-web`)**: runs under `ember_side.slice` (`Nice=10`, `CPUWeight=20`,
  `IOWeight=20`, `IOSchedulingClass=idle`, `MemoryHigh=64M`, `MemoryMax=96M`,
  `OOMScoreAdjust=500`) and hangs off `ember-side.target` (`ember-side.timer` fires 30 s after
  boot). It never competes with `ember.service` during HDMI boot or playback.
- **LG webOS app (`webos/`)**: packaged into `build/webos/com.ember.tv_0.1.0_all.ipk` with
  standard `tar` + `ar` (or `ares-package` if installed). No Node toolchain or LG SDK required.
- **LAN browser access**: when `/usr/share/ember/web` is installed on the Pi, any browser on
  the local network can also open `http://192.168.1.140:8097`.

## Local desktop testing

Run `ember-web` locally against the `webos/` frontend with sample data:

```sh
cargo run --release -p ember-web -- --web-dir webos --sample
```

Then open `http://localhost:8097` in a desktop browser (keyboard arrows, Enter, Escape/Backspace
map to TV D-pad, OK, and Back). Omit `--sample` to serve your local Ember config and library.

## Build and deploy `ember-web` to the Orange Pi

### 1. Cross-build the Pi binary

```sh
tools/pi/cross-build-web.sh          # -> build/pi/ember-web (aarch64, Debian trixie)
```

Unlike `cross-build-app.sh`, `ember-web` has no `libmpv`, `libgbm`, or ALSA dependencies and
does not need `build/pi/ember-media-aarch64.tar.xz`.

### 2. Install and enable the systemd side-service

```sh
tools/pi/install-web.sh --push --enable
```

By default `--push` targets `HOST=ember@192.168.1.140`, automatically uploads
`build/pi/ember-web` (installed atomically to `/usr/local/bin/ember-web`) and `webos/`
(installed to `/usr/share/ember/web`), installs `ember-web.service` (plus `ember_side.slice`,
`ember-side.target`, and `ember-side.timer` if not already present), enables `ember-web.service`
under `ember-side.target`, and restarts it immediately.

Useful flags:

```sh
HOST=ember@192.168.1.140 tools/pi/install-web.sh --push --status
tools/pi/install-web.sh --push --no-web                   # API-only, skip /usr/share/ember/web
tools/pi/install-web.sh --push --bin build/pi/ember-web   # refresh binary and restart
tools/pi/install-web.sh --push --disable                  # stop & disable ember-web.service
```

To change the listen address, web root, or extra CLI flags on the Pi, create
`/etc/ember/web.env`:

```sh
EMBER_WEB_BIND=0.0.0.0:8097
EMBER_WEB_DIR=/usr/share/ember/web
# EMBER_WEB_ARGS=--sample
```

Check live logs on the Pi:

```sh
ssh -i ~/.ssh/id_ember_dev ember@192.168.1.140 'journalctl -u ember-web -n 50 --no-pager'
```

## Build the LG webOS `.ipk`

```sh
tools/webos/package-ipk.sh
# -> build/webos/com.ember.tv_0.1.0_all.ipk
```

To pre-bake your Pi's URL as the default server inside the `.ipk`:

```sh
tools/webos/package-ipk.sh --server http://192.168.1.140:8097
```

The script:
1. Reads `id` and `version` from `webos/appinfo.json`.
2. Generates `icon80.png` (80×80) and `icon130.png` (130×130) from `assets/icons/ember_logo.png`
   inside a temporary staging directory.
3. Uses `ares-package` if available, or builds a spec-compliant webOS `.ipk` directly with
   standard `tar` + `ar` (`debian-binary`, `control.tar.gz`, `data.tar.gz` extracting under
   `./usr/palm/applications/<id>/`).
4. Verifies the archive members, metadata, and required app files before printing the size.

## Install on an LG webOS TV

### Option A: webOS Dev Manager (easiest, GUI)

1. On the LG TV, install **Developer Mode** from the LG Content Store, sign in with a free LG
   Developer account, turn **Dev Mode Status** ON, reboot, and turn **Key Server** ON.
2. On your computer, open [webOS Dev Manager](https://github.com/webosbrew/dev-manager-desktop),
   add your TV's IP address and the passphrase shown in the TV's Developer Mode app.
3. Click **Install** and pick `build/webos/com.ember.tv_0.1.0_all.ipk`.
4. Launch **Ember** from the TV home bar.

### Option B: `ares-install` CLI

With `@webosose/ares-cli` configured for your TV device (e.g. named `tv`):

```sh
ares-install -d tv build/webos/com.ember.tv_0.1.0_all.ipk
ares-launch -d tv com.ember.tv
```

### Option C: webOS Homebrew Channel (rooted TVs)

If your TV is rooted with [webOS Homebrew Channel](https://github.com/webosbrew/webos-homebrew-channel),
install the `.ipk` via webOS Dev Manager (using the Homebrew SSH target) or `scp` +
`luna-send` / Homebrew Channel's installer. Apps installed this way do not expire with LG's
Developer Mode timer.

### Configure the Pi server URL

On first launch (if not pre-baked with `--server`), open **Settings** in the webOS app and
enter your Orange Pi's URL, e.g.:

```
http://192.168.1.140:8097
```

The URL is saved in `localStorage` on the TV and persists across launches.

## Troubleshooting

### LG Developer Mode session expiry
- LG's Developer Mode disables itself (and removes sideloaded apps) when its countdown expires
  (typically 50 hours on older webOS, up to 999 hours on newer versions).
- Re-open the **Developer Mode** app on the TV and click **Extend** before it reaches 0, or
  enable automatic session renewal in **webOS Dev Manager** (or a periodic cron hitting the
  session renewal URL while the TV is on).

### Live TV: `.m3u8` (HLS) vs raw `.ts` streams
- LG webOS `<video>` / AVPlay handles **HLS (`.m3u8`)** natively and reliably, whereas raw
  unwrapped MPEG-TS (`.ts`) IPTV URLs frequently fail or stall in webOS's HTML5 video element.
- Prefer `.m3u8` / HLS output from your Xtream/IPTV provider (most Xtream servers serve HLS
  when requesting `/live/<user>/<pass>/<id>.m3u8` instead of `.ts`). If a channel only works as
  raw `.ts`, route it through `ember-web`'s stream proxy or an HLS-capable source.

### Jellyfin playback and HLS fallback
- webOS supports H.264/HEVC in MP4/MKV/TS with AAC/AC3/EAC3 audio natively, depending on TV
  model year, while TrueHD, DTS (on newer LG models), AV1 (on older models), or image-based
  subtitles (PGS/VOBSUB) often require server-side remux/transcode.
- If a Jellyfin direct-play URL shows a black screen, no audio, or triggers a media error, fall
  back to Jellyfin's **HLS (`master.m3u8`)** endpoint so Jellyfin remuxes/transcodes audio or
  video to a webOS-compatible profile.

### TV cannot reach the Orange Pi
- Verify `ember-web` is running: `tools/pi/install-web.sh --push --status`.
- Test from another device on the same LAN: `curl -I http://192.168.1.140:8097/`.
- Confirm the TV and Orange Pi are on the same VLAN/subnet (no AP client isolation) and port
  `8097` is open if a firewall is enabled on the Pi.
- Remember that after a Pi reboot, `ember-web` starts ~30 seconds after boot via
  `ember-side.timer` so HDMI `ember.service` boots at full speed first.
