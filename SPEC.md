# ember-native — Technical & Product Specification

**Version:** 0.1 (Draft)  
**Target Platform:** Orange Pi 3 LTS (Allwinner H6, Mali-T720, 2 GB RAM) + Projector; Desktop Linux dev build  
**Language:** Rust  
**Scope:** Personal appliance with **full V1 Ember parity** (Home, Jellyfin, Trex VOD, Live TV, Info, Cast, My List, OSD, Audio/Subtitles, Felt tap UI sounds).

---

## 1. Goals & Performance Targets

Replace Kodi 21.3 + `skin.ember` + `plugin.video.trekvod` + static XML nightly workarounds with a single, purpose-built native Rust binary that looks and feels identical to Ember while being dramatically lighter and faster.

| Metric | Current Kodi + Ember (Orange Pi 3 LTS) | `ember-native` Target |
| :--- | :--- | :--- |
| **Home idle CPU** | 19–23% (`kodi.bin`) | **≤ 1%** (event-driven redraw; 0 FPS when idle) |
| **Browsing RAM** | ~250–450 MB | **≤ 80 MB** (bounded LRU texture cache) |
| **Info page open latency** | 240–830 ms | **≤ 30 ms** (cached/SQLite in-process) |
| **Audio / Subtitle picker** | 400–500 ms | **≤ 15 ms** (direct `libmpv` track list) |
| **Search / Filter update** | Paged add-on reload | **≤ 20 ms** (in-process SQLite query) |
| **Cold boot to Home** | ~15–20 s | **≤ 5 s** (minimal Linux + systemd unit) |
| **Playback CPU** | ~21% (1080p AC3) | **≤ 20%** (DRM-PRIME zero-copy HW decode) |

### Non-Goals
- No third-party plugin/add-on ecosystem, no skinning engine, no XML UI runtime.
- No user accounts or per-profile logins (household profiles only, see §5.9), no public multi-provider onboarding wizard (personal appliance configured via a single `config.toml` + env secrets).
- No mouse/touch UX: 100% remote-driven (10-foot UI).

---

## 2. Target Hardware & Deployment Strategy

- **Production hardware:** Orange Pi 3 LTS (Allwinner H6 quad-core Cortex-A53, Mali-T720 GPU, HDMI 2.0a, Ethernet `eth0` + Wi-Fi backup), connected to a projector + 5.1/Atmos audio sink.
- **Safe prototyping:** Deploy to a **separate SD card** running minimal Armbian / Debian (or LibreELEC-patched kernel/FFmpeg image) so the existing LibreELEC + Kodi SD card remains an untouched instant fallback.
- **Desktop-first development:** Dual backend from day one:
  - **Desktop Linux (`dev`):** Wayland/X11 window + OpenGL ES 3 / OpenGL 3.3 + keyboard input + `libmpv` (software or VAAPI).
  - **Orange Pi (`pi`):** Direct DRM/KMS + GBM + EGL + OpenGL ES 2/3 (no X11/Wayland compositor overhead) + `libmpv` DRM-PRIME zero-copy + HDMI-CEC + USB RF remote.

---

## 3. Architecture & Tech Stack

```
┌──────────────────────────────────────────────────────────────────────┐
│                         ember-native (Rust)                          │
├──────────────────────┬───────────────────────┬───────────────────────┤
│   Input Layer        │   App State & Router  │   Data & Sync Layer   │
│  • /dev/cec0 (CEC)   │  • Focus engine       │  • SQLite (local DB)  │
│  • evdev (2.4GHz RF) │  • Screen stack       │  • Jellyfin REST API  │
│  • Keyboard (dev)    │  • Felt tap SFX       │  • Xtream / Trex API  │
├──────────────────────┴───────────────────────┴───────────────────────┤
│               Minimal Event-Driven OpenGL ES Renderer                │
│   • 1920×1080 virtual canvas   • Rounded cards, scrims, focus ring   │
│   • Figtree glyph atlas        • Async image decode + LRU GPU cache  │
├──────────────────────────────────────────────────────────────────────┤
│                       libmpv Playback Engine                         │
│   • H.264 / HEVC 10-bit HW decode (V4L2-request / DRM-PRIME)         │
│   • HDMI 5.1 / AC3 / EAC3 / DTS / TrueHD Atmos passthrough + PCM     │
│   • HLS / MPEG-TS Live TV + reconnect   • SRT / ASS subtitles        │
└──────────────────────────────────────────────────────────────────────┘
```

### Core Crates & System Libraries
- **Async runtime & HTTP:** `tokio`, `reqwest` (rustls), `serde` / `serde_json`.
- **Local storage:** `rusqlite` (bundled SQLite with WAL mode & FTS5 for instant VOD search).
- **Playback:** `libmpv` (via FFI / `libmpv2`) rendered either onto a DRM plane below the UI plane (zero-copy hardware composition on Pi) or via `mpv_render_context` FBO (desktop dev).
- **Graphics:** Custom minimal OpenGL ES 2/3 renderer (`glow` + `glutin`/`winit` on desktop; `drm` + `gbm` + `khronos-egl` on Pi).
  - Event-driven loop: blocks on `epoll`/tokio until an input event, network/image completion, animation tick, or playback OSD update arrives. **Zero frames rendered at idle.**
  - Text rendering: `fontdue` or `cosmic-text` rasterizing **Figtree** into a GPU glyph atlas.
  - Image decoding: background thread pool (`image` / `turbojpeg` / `webp`) resizing to exact display sizes before GPU upload; bounded LRU texture cache (e.g., 64 MB cap).
- **Input:**
  - **HDMI-CEC:** Direct Linux `/dev/cec0` (`ioctl`) or `libcec` wrapper.
  - **2.4 GHz USB RF Remote:** Linux `evdev` reading `/dev/input/event*` (arrows, OK/Enter, Back/Escape/BrowserBack, Info/Menu, Play/Pause, Volume, Home).
  - **Desktop Dev:** Keyboard bindings via `winit`.
- **UI Sounds:** Pre-decoded PCM buffers for the **Felt tap** sound set played over ALSA / `cpal` (non-blocking, muted during active video playback if needed, shutter silent).

---

## 4. Visual Design System (Ember Parity)

Must match the approved Ember design (`../kodi-skin/design/index.html` and `skin.ember/colors/defaults.xml`) with no redesigns.

### Color Tokens
| Token | Hex (ARGB → RGBA) | Usage |
| :--- | :--- | :--- |
| `e_base` | `#14171C` | Primary slate base background |
| `e_dimbg` | `#14171CD9` | Dimmed backdrop overlay |
| `e_accent` / `e_focus` | `#F5B83D` | Amber accent & 2px focus ring |
| `e_text` | `#F4F4F5` | Primary text |
| `e_text2` | `#D4D4D8` | Secondary text |
| `e_muted` | `#A1A1AA` | Metadata / muted labels |
| `e_dim` | `#71717A` | Subtle captions |
| `e_plot` | `#C4C4CC` | Synopsis / plot body |
| `e_ink` | `#0B0B0C` | Dark text on white focused buttons |
| `e_card` | `#1A1A1D` | Poster/card placeholder surface |
| `e_tile` | `#18191C` | Live TV / category tile surface |
| `e_navon` | `#FFFFFF1F` (12%) | Top-menu current page pill |
| `e_navfocus` | `#FFFFFF38` | Top-menu focused pill |
| `e_btn` | `#FFFFFF1F` | Unfocused action button |
| `e_pillon` | `#E4E4E7` | Focused action button white fill |
| `e_live` | `#E5484D` | Live indicator accent |
| `e_watched` | `#8A8A93` | Watched state indicator |

### Layout & Interaction Rules
- **Font:** Figtree (Regular, Medium, SemiBold, Bold).
- **Focus:** Thin **2px amber ring** (`e_focus`) + **1.03× scale** (short ~120 ms ease-out; no continuous/Ken Burns/blur animations). Focused action buttons use a **solid white fill** (`e_pillon`) with dark ink (`e_ink`).
- **One focused item per screen:** Never show two competing focus states.
- **No unusable on-screen controls:** No Back buttons, no scroll arrows.
- **Whole poster rows:** Grids align cleanly to full rows.
- **Top menu bar:** `Home`, `Jellyfin`, `Trex`, `Live TV`, and `Settings` gear icon. Current page uses the soft white 12% pill (`e_navon`).
- **Spotlight:** Whole hero banner is a single focus target with `SPOTLIGHT` label, dots, title/logo, 2-line meta row, and no extra buttons.

---

## 5. V1 Feature Parity Specification

### 5.1 Home Screen
1. **Top Navigation Bar:** `Home`, `Jellyfin`, `Trex`, `Live TV`, Gear (`Settings/Power`).
2. **Spotlight Carousel:** 5 curated trending items (Trakt weekly most-watched matched to Jellyfin first, else Trex). Auto-cycles gently; Left/Right steps items; OK opens Info; Down moves to rows.
3. **Rows below the Spotlight, in this order (matches the Kodi Home):**
   1. **My List** (poster cards, visible under the Spotlight): local watchlist across Jellyfin and Trex (movies and shows), synced to SQLite.
   2. **Continue Watching** (landscape 16:9 cards): merges **Jellyfin** in-progress movies + Next Up episodes and **Trex** in-progress movies + next episodes (from local watch history). Shows progress bar, title/show name, `SxxEyy` for episodes, and stream/duration metadata. OK opens Info (or resumes cleanly per Ember behavior).
   3. **Trending movies**, 4. **Trending shows** (poster cards): Trakt trending matched to Jellyfin first, else Trex.
   5. **New movies**, 6. **New shows** (poster cards): new releases, as the old nightly rows.
   - Empty rows are hidden. (A "Because You Watched" row was dropped, as it was in the Kodi setup.)

### 5.2 Jellyfin Page
- **Header tabs:** `Movies` | `Shows`.
- **Poster Wall:** Full-width virtualized poster grid (whole rows), sorted cleanly, displaying watched indicators.
- **Data source:** Direct Jellyfin REST API (`Items`, `Shows/NextUp`, `UserData`, `StreamDetails`), cached locally in SQLite for instant browsing and updated in the background.
- **Playback & Sync:** Direct stream URLs with Jellyfin auth header; reports playback start, periodic progress, stop/resume position, and Mark Watched/Unwatched back to Jellyfin.

### 5.3 Trex VOD Page
- **Header controls:** `Movies` | `Shows` tabs, `Search` pill (opens clean on-screen keyboard), `Category` filter pill, `Year` filter pill.
- **Default Browse View (when no search/filter active):**
  - `New` row and `Trending` row for the active tab (Movies or Shows).
- **Filtered / Search View:**
  - Queries local SQLite `trex.db` (~23k movies, ~6.6k series) directly—**instant results** with virtualized scrolling (no 48-item paging hack needed, while keeping GPU texture memory bounded via LRU eviction).
  - Posters rewritten to TMDb `w185` (or cached locally) to keep network bandwidth minimal.
  - Back clears active search/filter before leaving the page.
- **On-demand Details:** Fetches Xtream `get_vod_info` / `get_series_info` when opening Info, cached in SQLite (7-day TTL).

### 5.4 Live TV Page
- **Favourites Row:** Curated sports/favourite channels (16 channels with crisp transparent dark-theme picons stored locally).
- **Category Grid:** Live TV channel groups (e.g., Sports, News, Movies, etc.); selecting a category opens its channel grid.
- **Playback:** Direct Xtream/M3U HLS or MPEG-TS playback via `libmpv` with automatic stream reconnect on transient drops and fast channel zapping.

### 5.5 Info Page (Movies & Shows)
Unified Info view for both Jellyfin and Trex items (no split between `1153` and `DialogVideoInfo` needed):
- **Backdrop + Scrim:** Dimmed 16:9 fanart backdrop, title or clearlogo.
- **2-Line Meta Row:**
  - Line 1: Year, Runtime, `Ends HH:MM`, MDBList ratings (IMDb / RT / Trakt), and source icon (when no fileinfo is present).
  - Line 2 (when available): Source icon + real file metadata (`1080p · Dolby Atmos 5.1`, `4K HDR · AC3 5.1`, etc.).
- **Plot:** Clean truncated synopsis.
- **Action Row:**
  - `Play` / `Resume` (or `Play S·E` / `Resume S·E` for shows)
  - `Mark watched` / `Mark unwatched`
  - `Cast` (toggles Cast & Crew horizontal row below, including `Created by` for shows; sourced from Jellyfin library or Trakt/TMDb cache)
  - `Add to My List` / `In My List`
- **Shows Section:** Season selector + Episode horizontal list (with thumbnails, duration, watched state, resume progress). Focusing `Cast` swaps the lower area to the Cast row cleanly, matching Ember's T094 behavior.

### 5.6 Video Playback & Ember OSD
- **Codecs & Audio (must play all Jellyfin, Trex VOD, and Live TV content):**
  - 1080p & 4K H.264 / HEVC (8-bit & 10-bit) hardware-decoded via V4L2-request / DRM-PRIME (the decoded buffers are imported as EGL dma-bufs; no CPU copy).
  - **V1 limit (owner decision 2026-11-30): video above 30 fps drops frames.** V1 composites video with
    GL (libmpv render API) into the UI's plane. One full-screen 1080p pass costs ~15 ms on the
    Mali-T720 (fixed 432 MHz), and the OSD over video adds 7–10 ms. The result:
    - 23.976/24/25/30 fps play with 0 drops, OSD shown or hidden (needs `dither-depth=no`).
    - 1080p50 shows at an even 30 fps and drops ~20 frames/s, with or without the OSD. 720p59.94 and
      2160p50 are affected the same way.
    - Affected in the owner's lineup (2026-11-30 probe): beIN Sports 2/3/5+ and beIN MAX 1 (1080p50),
      S Sport / S Sport 2 (1080p50), NBA TV (720p59.94), TRT 4K (2160p50 HEVC10).
    - It degrades gracefully: mpv's `video-sync=audio` + `framedrop=vo` keep A/V sync at ~0 and the audio
      uninterrupted (no underruns).
    - AV1 (e.g. Jellyfin AV1 1080p50 items) has no hardware decoder on the H6 and is software-decoded:
      not smooth at 50 fps regardless.
  - **Post-V1: direct video plane.** Put the decoded NV12 on DRM plane 33 (overlay, the only YUV plane,
    z0), under the UI plane 43 (ARGB, z2), so the display engine composites and the GPU never touches
    video. The UI clears to transparent during playback and draws the OSD with alpha.
    - Verified 2026-11-30 with standalone mpv (`--hwdec=v4l2request --gpu-hwdec-interop=v4l2request-overlay
      --drm-drmprime-video-plane=0 --drm-draw-plane=2`): NV12 scanned out on plane 33, ~17 % CPU.
    - In ember: create the render context with `MPV_RENDER_PARAM_DRM_DISPLAY_V2`
      (`RenderContext::new_drm`). During playback, commit a libdrm `drmModeAtomicReq` that mpv fills with
      plane-33 properties, adding ember's plane-43 properties (ember uses drm-rs today).
    - Risks:
      - YUV→RGB happens in the display engine (plane COLOR_ENCODING/COLOR_RANGE: BT.709 vs 601,
        limited range), and ember's `shot` read-back no longer contains video, so colours need an owner
        check at the projector.
      - HEVC 10-bit output formats may not be accepted by plane 33 (keep the GL path as a fallback).
      - The display-engine scaler handles letterbox and SD upscaling.
      - mpv's overlay interop through the render API is untested.
      - Hotplug, mode switches, idle standby and drop accounting move to the atomic-commit path.
    - Estimate ~1–1.5 days. Measurements: docs/reports/video-osd-drops.md.
  - 5.1 audio (V1 scope, owner decision 2026-11-29): AC-3 and E-AC-3 HDMI passthrough (`audio-spdif=ac3,eac3`; E-AC-3 JOC passes untouched); TrueHD, DTS and multichannel PCM/FLAC are re-encoded to AC-3 5.1 (`af=lavcac3enc`), stereo stays PCM. The sink has no DTS, and TrueHD/MAT needs HDMI HBR plus multi-lane I2S, which kernel 6.18 lacks (docs/audio-passthrough.md). TrueHD/Atmos passthrough is post-V1 (LibreELEC's dw-hdmi HBR patches + a custom kernel).
  - Embedded & external subtitles (SRT, ASS/SSA, PGS) via `libmpv` + `libass`.
  - Auto refresh-rate switching (optional/configurable via DRM modeset: 23.976 / 24 / 50 / 60 Hz).
- **OSD & Seek Bar (Ember Style):**
  - Top/bottom scrim overlay showing title, `Ends HH:MM`, fileinfo badge (`1080p · Dolby Digital 5.1`), progress bar with elapsed/remaining time.
  - Action buttons: `Play/Pause`, `Audio` track picker, `Subtitles` track picker, `Stop` (and `Channels` quick list for Live TV).
  - Instant track switching via `libmpv` properties (`aid`, `sid`, `track-list`).
  - Left/Right seeks (±10 s / ±30 s / chapter-aware); Back hides OSD or stops playback on second press (or dedicated Stop/Back behavior matching Ember).
- **No background playback (owner requirement; Kodi got this wrong):** leaving the player by any path (Back, Stop, Home, Menu, an error, shutdown) fully stops playback: mpv stopped and idle, the stream's network connection to the provider closed, the audio device released, no reconnect or prefetch left running. Audio never continues on a menu. Live TV zapping closes the old stream before opening the next, so there is only ever one provider connection.

### 5.7 Settings / Quick Menu (Gear Icon)
Minimal modal menu (no stock blue dialogs):
- `Refresh Library & Catalogue` (triggers background sync)
- `Audio Output / Passthrough` (HDMI Auto / Passthrough / Stereo PCM)
- `System Info` (IP address, CPU temp, disk space, last sync time)
- `Power` (`Turn off projector`, `Reboot`, `Power Off`, `Restart Ember`). `Turn off projector` comes first: it puts the projector and soundbar into standby over HDMI-CEC right away, exactly like the idle timeout (§5.8); the appliance keeps running.

### 5.8 Display Power
- **Owner requirement: the projector is never left on all night.** After `[display] idle_standby_mins` (default 15, `0` disables) with no remote input on the menus, Ember puts the projector and soundbar into standby over HDMI-CEC. The appliance itself keeps running (no reboot or power-off).
- The timer resets on any key from either remote and restarts when playback ends. It never runs while a video plays (a paused video counts as playing) or while a final Settings action is under way. It is a deadline in the event loop, not a poll.
- **Asleep:** zero frames are drawn; the spotlight auto-cycle, clock and other redraw timers stop; UI sounds are muted.
- **Wake:** the first remote key wakes the projector and soundbar (CEC) and is otherwise swallowed: no focus move, nothing opens, no sound. Timers and sounds come back. If the projector reports it was turned on with its own remote, the asleep state clears the same way (and the timer runs again).
- At start, if CEC reports the projector is already off (e.g. the box rebooted at night), Ember starts asleep without sending anything.
- Desktop backend: no CEC; the transitions are logged and nothing is drawn while "asleep". `--idle-standby-secs N` shortens the timeout for testing.

### 5.9 Profiles & Autoplay Next Episode
- **Profiles** are household profiles, not accounts. Profile 1 `Home` always exists and cannot be deleted. Other profiles have a name, one of eight avatar colours and an optional 4-digit PIN. The PIN is a convenience lock for the picker, not security: there are no passwords, sessions or tokens.
- A picker appears at startup when there is more than one profile, or when the only profile has a PIN. Otherwise the only profile is selected automatically. Settings → Profile switches profile, renames, changes the colour, toggles autoplay, sets, changes or removes the PIN, and adds or deletes profiles.
- **Watch state is per profile and stored locally** in `ember.db` for both Jellyfin and Trex: watch history, resume positions, watched flags and My List. Jellyfin's own played and resume state is no longer read for the UI. Trakt and Jellyfin stay single shared accounts; no per-profile Jellyfin users or Trakt accounts. The Jellyfin played state is only written to the server for profile 1.
- **Autoplay next episode** (per profile, default on): for episodes with a next episode, an Up-next card appears 30 s before the end. Its 10 s countdown then starts the next episode unless the viewer picks **Cancel** (Back also cancels). **Play now** starts it at once. The current episode is marked watched when autoplay moves on. Movies, live TV and the last episode of a show never autoplay.

---

## 6. Data Storage, Background Sync & Secrets

### Local SQLite Database (`ember.db`)
Single WAL-mode SQLite database replacing `Ember_Data.xml`, `trex.db`, `history.json`, and `mylist.json`:
- `jellyfin_items` / `jellyfin_episodes` (synced from Jellyfin API)
- `trex_movies` / `trex_series` / `trex_categories` (+ FTS5 virtual table for instant title search)
- `trex_details_cache` (`vod_info` / `series_info`, 7-day TTL)
- `live_channels` / `live_groups` / `live_favourites`
- `mdblist_cache` (ratings, 7-day TTL)
- `trakt_cache` (weekly trending and history for Spotlight and the Trending rows)
- `profiles` (household profiles, optional PIN hash, autoplay toggle)
- `watch_history` (playback progress, resume positions and watched flags per profile, Jellyfin & Trex)
- `my_list` (user watchlist items per profile, Jellyfin & Trex)

### Background Sync
- Runs automatically on a timer (e.g., 05:00 daily, plus lightweight incremental Jellyfin/Continue-Watching refresh on startup and after playback stops).
- Never blocks the UI thread; UI reads from SQLite and updates smoothly when new data lands.
- Downloads and pre-scales Spotlight/Home/Favourite art into a local disk cache (`~/.cache/ember/art/`), pruning unused images.

### Configuration & Secrets
- Stored outside the repo (e.g., `/etc/ember/config.toml` or `~/.config/ember/config.toml`, mode `0600`).
- Holds: Jellyfin URL + API token, Xtream/Trex base URL + credentials, MDBList API key, Trakt client ID + token path.
- **Security rules:** Never log credentials, tokens, or raw stream URLs (always mask `/live|movie|series/<user>/<pass>/`). Never duplicate Trakt refresh tokens across two running machines (Trakt rotates refresh tokens).

---

## 7. Delivery Plan (De-Risk First, Then Full V1)

### Phase 0: Orange Pi 3 LTS Hardware Spike (1–2 Days, Blocking Gate)
Before writing the full UI, prove the hard Allwinner H6 bits on the spare SD card:
1. Boot minimal Linux (Armbian or custom image with H6 V4L2-request / Cedrus kernel + patched FFmpeg/`libmpv`).
2. Verify `mpv` plays a **1080p H.264/HEVC + 5.1/Atmos** Jellyfin file and a **Trex Live TV** stream with **zero-copy DRM-PRIME hardware decode** (< 25% CPU, zero dropped frames, working 5.1/Atmos audio).
3. Verify **HDMI-CEC** (`/dev/cec0`) and **2.4 GHz USB remote** (`evdev`) deliver clean key events.
4. Verify a minimal Rust DRM/GBM/GLES2 binary renders a solid frame + Figtree text at 1080p on Mali-T720 and idles at **< 1% CPU**.

*Exit gate:* If Armbian's stock FFmpeg/kernel lacks H6 V4L2-request zero-copy, decide immediately whether to pull LibreELEC's patched kernel/FFmpeg packages onto the SD card before proceeding.

### Phase 1: Core Engine & Desktop Harness
- Workspace & crate layout (`ember-core`, `ember-data`, `ember-render`, `ember-player`, `ember-app`).
- Event-driven GLES renderer (quads, rounded masks, gradients/scrims, Figtree text, async LRU image loader, 2px amber focus ring + 1.03 scale).
- Unified Input router (Keyboard + `evdev` + `/dev/cec0`) + Felt tap audio cues.
- SQLite schema + Jellyfin, Xtream/Trex, Trakt, and MDBList async clients.

### Phase 2: Full V1 Screens & Playback
- Top nav bar + Home (Spotlight, My List, Continue Watching, Trending and New rows).
- Jellyfin Movies/Shows walls + playback progress/watched sync.
- Trex VOD browse + instant Search/Category/Year filters + on-screen keyboard.
- Live TV Favourites + Categories + stream reconnect handling.
- Unified Info page (movies + shows, seasons/episodes, cast row, My List, Mark Watched).
- Embedded `libmpv` playback + Ember OSD, seek bar, instant Audio/Subtitle pickers, and Settings/Power gear menu.

### Phase 3: Pi Integration & Acceptance Verification
- Cross-compile (`aarch64-unknown-linux-gnu`) and install as a `systemd` service on the spare SD card.
- Verify all acceptance criteria on the projector with both remotes.

---

## 8. V1 Acceptance Criteria

1. **Idle efficiency:** Home screen idles at **≤ 1% CPU** and **≤ 80 MB RAM** on the Orange Pi 3 LTS.
2. **Responsiveness:** Opening Info, toggling Cast, filtering/searching Trex VOD, and opening Audio/Subtitle pickers all respond in **≤ 30 ms**.
3. **Visual fidelity:** Side-by-side screenshots match Ember's approved palette, Figtree typography, 2px amber focus ring, whole poster rows, and single focused item per screen.
4. **Playback:** 1080p/4K H.264 & HEVC movies, 5.1 audio tracks (AC-3/E-AC-3 passthrough, others as AC-3 5.1), SRT/ASS subtitles, and Trex Live TV streams play smoothly with zero stutter and working resume/watched sync.
5. **Input:** Both the TV remote over HDMI-CEC and the 2.4 GHz USB remote navigate every screen, OSD, and on-screen keyboard without dead ends.
6. **Zero Kodi dependency:** Runs standalone on the spare SD card while the original LibreELEC SD card remains untouched.
