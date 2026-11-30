# integrate: ember-app as the appliance shell (worker report)

Status 2026-11-29 ~19:10. ember-app now runs the whole appliance on the desktop (winit) and on the Pi
(DRM/KMS). It shows real data from the store, plays video under the UI in the same frame (V4L2-request
hardware decode on the Pi), reads both remotes and plays UI sounds. Nothing is committed.

## What works end to end (verified)

| Flow | Desktop | Pi |
|---|---|---|
| Home on real data (Spotlight, My List / Continue / Trending / New rows from `Store::home()`, rank tags on `*_trend` rows) | `--shot` | live readback |
| Top menu ↔ page focus (Up/Back at a page edge → menu, Down → page, OK switches page, gear → Settings) | `--keys` shots, unit tests | FIFO keys |
| Jellyfin wall, Trex rows + Category/Year pickers + keyboard search (live results from SQLite), Live favourites + curated groups + channel grid | shots | Trex shot |
| Info (movie and show: seasons, episodes, next up, cast, crew, `Ends`), Mark watched / My List into the store | shots | shot |
| Settings modal (Refresh, Audio output → player + persisted in `meta.audio_output`, System Info, Power) | shot, unit test | — |
| Trex VOD playback (resume from local history, OSD, audio picker, stop → Info → history → Continue Watching) | vaapi, 0 drops | **v4l2request, 0 decoder drops** |
| Jellyfin playback with `--no-report` (Authorization header, nothing reported) | vaapi, 0 drops | — |
| Live TV (Xtream stream, OSD with EPG title / `num · name · 17:30 – 19:00`, channel quick list, zap) | yes | yes |
| Leaving playback stops it for real (owner requirement) | checked | checked |
| Sync change notifications redraw (EventLoopProxy / eventfd); art downloads fill walls as they land | yes | yes |
| Remotes: ember-input grabs the air-mouse nodes + `dw_hdmi`, CEC LA 4 | — | started, keys need the owner |

Every test run used `--no-report --no-power`. With that flag the code never calls `SyncHandle::mark_watched`
or `SyncHandle::playback` (one gate, `opts.no_report`, logged at start; stop uses `refresh_continue()`).
This rests on that gating and the log lines; I did not sniff the traffic to Jellyfin.

## Architecture (crates/ember-app/src)

- `shell.rs`: page state (Home `App` + `JellyfinScreen`/`TrexScreen`/`LiveTv`) and a layer stack (`Info`,
  `LiveGroup`, `Keyboard`, `Settings`, `Osd`).
  - Routes every `Outcome` and owns the top menu.
  - Draws exactly one focus: pages under a modal or the menu are drawn inside `widgets::with_focus_hidden`.
    That is a new thread-local in ember-ui that `focus_ring`, `focus_amount`, cards, pills, segmented tabs,
    capsules, the Trex picker, channel tiles and Home's own drawing honour.
  - Opaque screens sit on an e_base fill.
  - Sounds: Cursor on arrow moves, Click on OK/open/play, Back on pop.
  - Page screens are rebuilt from fresh data until they get their first key, so they open on content and not
    where an empty build left them.
- `map.rs`: every ember-data → ember-ui / Home conversion, including EPG now/next and `guide_until`.
- `art.rs`: the renderer only decodes local JPEG/PNG and caches failures forever.
  - URLs resolve to "" until a background thread (6 parallel, tokio) has downloaded them into
    `~/.cache/ember/ui-art`. That is a separate directory because sync prunes its own art dir. It is trimmed
    to 256 MB at start.
  - Views are re-mapped at most every 400 ms while downloads land.
  - Failed downloads are not retried until the next start; a channel without its picon falls back to the
    name tile.
- `playback.rs`: `Session` = mpv (`vo=libmpv`, Profile::Desktop/Pi) + `RenderContext::new_gl` into FBO 0.
  - The frame order is: reset GL state → `render` → UI → `Renderer::present_over` (render-perf added it on
    request) → swap/flip → `report_swap`.
  - Dropping a session is the only way playback ends: `mpv_terminate_destroy` is synchronous.
- `gl.rs` (state reset, readback), `system.rs` (IP/temp/disk/last sync, `systemctl reboot|poweroff`, falling
  back to `sudo -n`), `cmd.rs` (stdin/FIFO commands on both backends).
- Flags: `--sample`, `--no-report`, `--no-power`, `--no-sync`, `--no-sfx`, `--play FILE`.
  - Without a usable config the app falls back to the sample library.
  - RestartEmber re-execs the binary after the backend has released DRM and devices.
- `build.rs` bakes rpath `/opt/ember/lib` when linking against `EMBER_MPV_LIB_DIR`.
- `scripts/cross-build.sh` builds `build/integrate/ember-app` (own target dir, libmpv sysroot pulled from the
  Pi).
- `tools/pi/deploy-app.sh` gained `BIN=` (the default is unchanged).
- Tests: 28 in ember-app.
  - Shell: menu/page focus, gear, no-power, Info push/pop, Trex paging, and **every exit path drops the mpv
    session** and no overdue timer leaves the loop spinning. The exit-path test uses a headless mpv: Stop key, Back×2, Home, Stop button, menu jump, shutdown and a
    failing stream.
  - Also map, art, Home `set_data`.
  - ember-ui 60/60 and ember-input 16/16 pass. clippy is clean for ember-app/ember-ui, apart from one
    dead-code warning in `kms/gpu.rs` (render-perf's file).

## Playback stop (owner requirement), measured ~1 s after the keys

| | provider stream connections | mpv audio |
|---|---|---|
| Desktop, live playing → Back,Back(,Back) | 1 → **0** | PipeWire `mpv` sink-input 1 → **0** |
| Desktop, zap via OSD channel list | never more than 1 (old mpv destroyed before the new one opens) | — |
| Desktop, Trex VOD → Back,Back | 1 → **0** | 1 → **0** |
| Pi (`--no-sfx` so only mpv can hold the PCM), live → Back×3 | 1 → **0** | `card2/pcm0p/sub0` RUNNING → **closed** |
| Pi zap | 1 at every 0.5 s sample | closed while switching |
| Pi Trex VOD → Back,Back | 1 → **0** | RUNNING → **closed** |

mpv teardown takes 170–390 ms. Trex positions are written before teardown, and Jellyfin only gets
`refresh_continue` (no report) under `--no-report`. Home from the player, a page jump and SIGTERM/quit all
stop playback too.

## Pi measurements (Orange Pi 3 LTS, 1080p60, lean Mesa `/opt/ember/mesa` unless noted)

| What | Result |
|---|---|
| Idle CPU, Home with the Spotlight auto-cycling | 0.81 % (system Mesa) / 1.33 % (lean Mesa) of one core over 60 s; ~180 frames/min of crossfade |
| Idle CPU, Home with focus in the rows (no cycling) | **0.16 %** over 60 s |
| RSS idle on Home (lean Mesa) | **54 MB** VmRSS (anon 25 MB, file 30 MB). System Mesa: 112 MB |
| Trex 1080p VOD (H.264, AAC 5.1 decoded to PCM on `ember_hdmi`), OSD hidden | hwdec=**v4l2request**, decoder drops 0, **25.5 % of one core** for the whole process (mpv incl.), SoC 68 °C |
| VO drops | 17 in the first 174 s of the first run (not attributed; the OSD was up for part of it); none added over the following 50 s with the OSD hidden; 0 in three later ~10–230 s runs |
| GPU per frame during 1080p playback (`EMBER_GPU_TIMING=1`, glFinish; `present_over` draws the full UI, no layer cache) | OSD + audio picker visible: **10.8–11.5 ms avg, 26 ms max**, 24 fps, 0 drops, process 25–26 %. OSD hidden: 1.8 ms avg. The stats line's "cpu ~34 ms" is draw→commit wall time and includes mpv's render call waiting for the frame's display time |
| Idle after render-perf's `warm()` hook (applied in kms/mod.rs and desktop.rs, skipped while video plays) | 0 frames over 5 s with focus in the rows |
| Paused playback | 5 % of one core: mpv keeps filling its demuxer cache (RSS +9 MB / 5 s up to the 96 MiB cap) and the OSD's cached-range bar redraws ~1/s. No timer spin (that bug was fixed and has a test) |
| RSS while playing | ~270 MB (mpv demuxer cache 96 MiB + decoder buffers) |
| Panfrost faults | none (`js fault` count 0) |
| Video path | mpv composites the V4L2 frames through EGL dma-buf into our FBO (render API), the UI is drawn over them, one plane; DRM_DISPLAY_V2 is not used |

**Against SPEC targets:** playback 25.5 % of one core vs **≤ 20 %** (misses; whole process incl. AAC→PCM
decode and the UI's frame loop); idle with the Spotlight cycling 0.8–1.3 % vs **≤ 1 %** (borderline, the
crossfade frames are GPU-bound, render-perf's area); idle in rows 0.16 % and RSS 54 MB meet ≤ 1 % / ≤ 80 MB.
`~/integrate/ember-app` on the Pi is the final build (19:32, with the warm hook). Nothing is left running on the Pi.

## USB remote dongle (1915:1025) re-enumeration

- **It is real, and it is not caused by ember-input.** `usb 5-1: reset full-speed USB device` repeats every
  ~1.48 s with no gap from 17:33 to 18:10. That span covers my instance starting (17:51), my instance stopping
  (18:05) and render-perf's instance.
- The kernel ring buffer is saturated with these lines, so count by timestamp, not by `grep -c` (the
  `usbcount.sh` approach: lines newer than `uptime - N`).
- These are resets, not disconnects: `/dev/input/event2..4` stay, and ember-input's grabs persist. The
  dongle's USB-Audio interface (card 0) is what comes and goes.
- Likely a usbhid/ohci error recovery on the dongle's endpoints (e.g. the remote unpaired or asleep).
  Next checks for the owner: another USB port, a powered hub, or `usbcore.quirks=1915:1025:...`.
- Idle CPU is unaffected (0.16 %). Each reset wakes the app's uevent listener, which ignores non-DRM events.

## Changes outside crates/ember-app

- `ember-core/src/input.rs`: `Key::VolumeUp`, `VolumeDown`, `Mute` (+ `--keys` names). `ember-input/src/keymap.rs`:
  KEY_VOLUMEUP/DOWN/MUTE mapped, volume repeats like arrows, test updated. In the app, volume keys change
  mpv's volume/mute only while playing.
- ember-ui (all workers had finished): `widgets.rs` (`with_focus_hidden` / `focus_hidden`, honoured by
  `focus_ring`, `focus_amount`, `poster_card`, `landscape_card`, `pill`; empty image paths never requested),
  `jellyfin/wall.rs` (tabs/capsules honour focus_hidden, no prefetch of empty paths), `trex.rs` (picker
  focus), `live.rs` (**API change:** `live::Channel.now: String`; caption = programme on now, else the name
  under a picon, else empty; empty logos skipped).
- `tools/pi/deploy-app.sh`: `BIN=` override. Requested and received from render-perf:
  `Renderer::present_over`.
- `README.md`: status, crate table, run flags.

## Deviations

- `Store::home()` (~17 ms on the Pi) runs on `Change::Home`/`Change::Jellyfin`, when art lands, and when Home
  is shown again after a local write (watched, My List, playback). The last case happens on that key press;
  otherwise it never runs on the input path.
- OK on a Continue Watching episode opens the episode's Info (Resume S·E); Play/Pause on a card resumes
  directly.
- Live TV `Route::LiveGroup` carries the category name; the shell maps it back to the group id.

## Screenshots checked

Desktop, real data, `--shot`/live readback: Home (spotlight, rows, rank tags), Jellyfin wall, Trex rows,
category picker, keyboard with live search, "No results", Live TV page, Türkiye channel grid with guide
captions, movie Info, show Info (seasons/episodes), Settings modal, e_base pixel (20,23,28) on every page.
Desktop playback: test clip under the OSD, Trex VOD with the audio picker, live channel with the channel
list and EPG sub line, Jellyfin film. Pi (live readback): Home before/after sync, Trex page, Info, VOD
playing, OSD over video, page after stop, Continue Watching with the new Trex history entry.

## Gaps / needed changes outside ember-app

- **ember-render:** no WebP decoder. Sync caches some art as `.webp`; those logos fall back to the title.
  Either add the `webp` feature or have ember-data prefer JPEG/PNG variants.
- **ember-render:** an empty or failed image key is logged once per size. Empty keys are now never requested
  from ember-ui or ember-app.
- **ember-ui:** `InfoScreen` has no `set_view`, so a late details/ratings refresh rebuilds the page only while
  focus is still where it opened.
- **ember-ui:** the live tile caption now shows the programme on now (owner polish + EPG).
- **ember-ui OSD channel list:** 5-digit channel numbers are truncated ("401…"). Some channel names contain
  superscript glyphs Figtree lacks ("TABII SPORT 1 ▯▯▯"). Either strip them in ember-data `text::` or add
  font fallback.
- **ember-data:** Trex `record_progress` ignores positions under 30 s (by design).
  The desktop's `Cannot load libcuda.so.1` comes from mpv probing hwdecs and is harmless.
- **Info:** cast headshots on the Pi appear only after the art thread has fetched them (first open shows
  plain discs).
- **Pi:** the mpv warning `fbo-format 'rgba8' failed to initialize` comes from the Pi profile's GL options,
  which don't apply to the render API. Harmless; ember-player could drop them for `RenderApi`.
- **Not done:** Jellyfin progress reporting has been exercised only in code (it is gated off in every test by
  `--no-report`). There is no per-season lazy loading: all seasons load on open (fine for local SQLite).

## Hands-on steps for the owner (at the projector)

On the laptop, in the repo:

```sh
crates/ember-app/scripts/cross-build.sh
DIR=integrate BIN=build/integrate/ember-app tools/pi/deploy-app.sh run --no-report
```

Drop `--no-report` only when you want Jellyfin to get progress and watched state. Log:
`~/integrate/ember-app.log`.

1. **Both remotes, every screen:**
   - Air-mouse: arrows, OK (left button), Back (right button), Menu, Play/Pause.
   - TV remote: arrows, OK, Return, Play/Pause, Stop.
   - Walk Home → each page → Info → Play → OSD (bar seek, Audio, Subtitles) → Back/Back to the menu.
   - Check there are no dead ends, and that no key reaches the tty1 console.
   - Check volume keys on the TV remote: they adjust mpv only while playing.
2. **Background audio:** while a live channel plays, press Back twice. Sound must stop at once, and the
   soundbar must drop the stream. Also try Home from the player.
3. **Passthrough by ear:**
   - Settings → Audio Output → Passthrough (the default on the Pi): play an AC-3/E-AC-3 Jellyfin file. The
     soundbar should show "Dolby Audio".
   - Switch to HDMI Auto / Stereo PCM during playback: audio should re-init without stopping.
   - After stopping, the UI sounds (Back click) must play as PCM, not as noise.
4. **Projector picture:** the video sits under the OSD with no tearing. The OSD fades in and out smoothly
   enough. Note whether the Spotlight crossfade looks choppy (GPU-bound; render-perf's work).
5. **Dongle:** check whether keys from the air-mouse ever get lost. The USB resets every ~1.5 s may eat
   presses. If they do, try another USB port.
6. **Power menu:** Restart Ember / Reboot / Power Off from Settings. These were never triggered in tests.
   Without `--no-power` they run `systemctl reboot|poweroff`.
