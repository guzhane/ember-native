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

## API: profiles

`ember-web` is an unauthenticated LAN API. Profiles only separate watch state on the Pi; the
PIN is a household lock for the picker, not security.

### Selecting a profile

Clients send the query parameter `profile=<id>` on every `/api/*` request, for example
`/api/home?profile=2`. It is a query parameter rather than a header so that GET requests need
no CORS preflight.

- Missing `profile` → profile `1` (`Home`). Clients that do not send it keep working.
- Unparsable or unknown id → `404 {"error":"unknown_profile"}`. The webOS app clears its
  remembered profile and reopens the picker, so it never writes into another profile silently.

Every handler that reads or writes user state (home, info, episodes, play, progress, watched,
My List, Trex and Jellyfin browse) acts for the selected profile.

### Endpoints

All bodies and responses are JSON. Errors use the shape `{"error":"<code>"}`.

| Method & path | Body | Success | Errors |
| :--- | :--- | :--- | :--- |
| `GET /api/profiles` | — | `200` `[{id, name, color, has_pin, autoplay}]` | — |
| `POST /api/profiles` | `{name, color?}` | `201` profile | `400 invalid_name` |
| `POST /api/profiles/{id}` | `{name?, color?, autoplay?}` (any subset) | `200` profile | `400 invalid_name`, `404 not_found` |
| `POST /api/profiles/{id}/pin` | `{current?, pin}` | `204` | `403 wrong_pin`, `400 invalid_pin`, `404 not_found` |
| `POST /api/profiles/{id}/unlock` | `{pin}` | `204` | `403 wrong_pin`, `404 not_found` |
| `DELETE /api/profiles/{id}` | — | `204` | `409 cannot_delete_default` (id 1), `404 not_found` |

Notes:
- A profile object is `{"id": 1, "name": "Home", "color": 0, "has_pin": false, "autoplay": true}`.
  The PIN hash is never sent. `color` is an index into the 8-colour palette.
- `POST /api/profiles` takes `name` (trimmed, 1–24 characters) and an optional `color`. A
  missing `color` gets the next palette colour. Any `color` is taken modulo 8.
- `POST /api/profiles/{id}` changes only the fields it sends. A `name` is validated before
  anything is written, so a bad name changes nothing.
- `pin` must be exactly 4 ASCII digits, or `""` to remove the PIN. If the profile has a PIN,
  `current` must match it to set, change or remove the PIN; a profile without a PIN ignores
  `current`.
- `unlock` returns `204` for a profile without a PIN.
- Malformed JSON bodies return `400 {"error":"bad_request: …"}`.
- Unknown profile ids in paths return `404 not_found`; a non-numeric `{id}` is also `not_found`.
- Store write failures return `500 {"error":"store write failed"}`.

### Playback: `PlayDto`

`GET /api/play/...` adds two fields:

- `autoplay: bool`: the active profile's autoplay setting. Always `false` for live TV and movies.
- `next: NextDto | null`: the episode that autoplay would start next. `null` for movies, live
  TV and the last episode of a show. `NextDto` is
  `{item, title, label, show_title, thumb}`, where `item` is an `ItemRefDto`, `title` is the
  episode title (may be empty), `label` is `"S2 · E5"`, and `thumb` is an `/api/art/{token}`
  URL or `null`.

The webOS app uses these fields to show the Up-next card: it appears 30 s
before the end of an episode and counts down from 10 s, or starts immediately on Play now.
Cancel hides it for the rest of that episode.

### Progress: `ProgressReq.finished`

`POST /api/progress` records the position for the active profile, for both Jellyfin and Trex.
It accepts a new optional boolean, `finished` (default `false`). When `true`, the item is marked
finished after the position is recorded, whatever the position. The client sends this when
autoplay moves on to the next episode.

Jellyfin playback session reports (`report_start`, `report_progress`, `report_stopped`) are still
sent on every progress call, unchanged, so Jellyfin transcode sessions stay alive.

## Upgrading to profiles

- **Update the Pi's `ember` and `ember-web` together.** Both binaries share `ember.db`. Schema
  migration v6 changes the database, and a binary refuses to open a database whose schema
  version is newer than it knows. An older `ember` therefore cannot start on the upgraded
  database, and an older `ember-web` cannot serve it.
- **Back up `ember.db` before deploying.** The database is
  `~/.local/share/ember/ember.db` for the `ember` user. Stop `ember.service` and
  `ember-web.service`, then copy `ember.db` together with any `ember.db-wal` and
  `ember.db-shm` files that exist.
- **Migration v6 rebuilds `watch_history` and `my_list`.** Existing Trex history and My List
  rows move to profile 1 (`Home`). Jellyfin played and in-progress state is copied into profile 1
  as well, so the existing Jellyfin "Continue watching" and played flags carry over. No other
  profile exists until one is created.
- **v5 is the Spotlight history table.** It comes from the unmerged `home-page-more-dynamic`
  branch, whose build already moved the Pi's database to v5; it is created only if missing.
- **Rolling back means restoring the backup.** An older build cannot read the v6 schema, so
  reverting the binaries alone does not work. Restore the `ember.db` copy made before the upgrade
  while the services are stopped.
- **Jellyfin is still one account.** Jellyfin playback session reports go to the single
  Jellyfin user for every profile, so other Jellyfin apps see the household's playback
  progress. Ember's own Continue watching and resume positions are per profile. Only profile 1
  writes played state back to Jellyfin (`/api/watched`).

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
