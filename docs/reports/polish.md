# polish: V1 polish and the last SPEC misses (worker report)

Status 2026-11-29 ~21:30. Nothing is committed. Every app run used `--no-report --no-power`.
Pi runs also used `--no-sync --stats` and the lean Mesa. They ran on real data, in `~/polish` on the
Pi. ember.service was not enabled, the Pi was not rebooted, and mmcblk2 was not touched.

## Measurements (Pi, 1080p60, same method before/after)

Method notes:
- **Idle CPU** is the whole process: utime+stime ticks from `/proc/PID/stat` over 60 s, starting
  25 s after start.
- **Base** is the tree as I found it, built at 19:40 (`ember-app-base`). **Final** is the current
  tree (`ember-app-final`).
- **Flip histograms** come from the vblank sequence numbers of the page-flip events. They count
  intervals only while a frame was wanted back to back: 1v = 60 fps, 2v = 30 fps.
- **Pipeline on/off** was compared with the same binary, toggled with `EMBER_KMS=serial`.
- **Per-thread CPU** comes from `/proc/PID/task/*/stat` over 30 s, starting 10 s into the file.

| What | Base | Final | SPEC |
|---|---|---|---|
| Idle, Home, spotlight auto-cycling (3 × 60 s) | 1.20 / 1.18 / 1.23 % (earlier run: 1.33 / 1.35 / 1.27 %); ~175 frames/min | **0.80 / 0.85 / 0.97 %**; ~95 frames/min | ≤ 1 % ✔ (thin margin) |
| Idle, focus in the rows (60 s) | 0.20 % | **0.10 %** | ≤ 1 % ✔ |
| RSS idle on Home | 51–52 MB | 58–59 MB (+~6 MB: the two fallback fonts parsed by fontdue) | ≤ 80 MB ✔ |
| Half-rate idle fades (final, 60 s, 6 fades) | — | 2v 87.2 % · 3v 5.8 % · 4+v 7.0 % (about one slow interval per fade: the ~30 ms F1 layer build) | even 30 fps steps |
| Jellyfin wall scroll with the peek row (10 down + 10 up) | — | 1v 96.3 % · 2v 3.4 % · 3v 0.3 %; GPU ≤ 13.3 ms; layer mode `-` (direct) | 60 fps |
| Vertical row scroll, flip intervals (6 down + 7 up) | serial: 1v 49.3 % · 2v 47.9 % · 3v 2.7 % | **pipelined: 1v 96.7 % · 2v 3.3 %** | 60 fps |
| Row focus moves (16 rights) | serial: 1v 78.0 % · 2v 22.0 % | **1v 95.2 % · 2v 4.8 %** | 60 fps |
| Spotlight crossfades by key (8 rights) | serial: 1v 94.2 % · 2v 4.9 % · 3v 0.9 % | **1v 97.6 % · 2v 2.4 %** | 60 fps |
| Playback 1080p H.264 + AC-3 (passthrough), local file, OSD hidden | 14.9 % | **14.8 %** | ≤ 20 % ✔ |
| Playback 1080p H.264 + AAC 5.1, local file, OSD hidden | 20.2 % | 22.8 % / 24.2 % (two runs); **20.2 % with `af=`**, i.e. the new AC-3 re-encode costs ~3–4 % | ≤ 20 % ✘ |

The 2v intervals left after pipelining are mostly the one ~30 ms layer-build frame at the start
of a transition (PERF.md). The `serial` column uses the final binary with `EMBER_KMS=serial`,
which is the old loop.

Per-thread CPU during playback (% of one core, 30 s):

| Thread | AC-3 base | AC-3 final | AAC 5.1 base | AAC 5.1 final |
|---|---|---|---|---|
| main (ember-app: mpv render call, swap/commit, our loop/UI) | 9.30 | 9.03 | 9.50 | 9.03 |
| mpv `core` (audio decode/filters, playloop) | 2.93 | 3.00 | 7.57 | 10.87 |
| mpv `ao` | 0.80 | 0.77 | 1.23 | 0.93 |
| mpv `vo` | 0.40 | 0.43 | 0.40 | 0.40 |
| FFmpeg h264 v4l2request threads (4) | 1.51 | 1.57 | 1.54 | 1.54 |
| **Total** | **14.93** | **14.80** | **20.23** | **22.77** |

Main-thread split for AAC 5.1 (final, `--stats`, per 5 s):

| Part | Share of the main thread | Per frame |
|---|---|---|
| Total | 442 ms | |
| mpv render call | 324 ms | ≈ 2.7 ms |
| swap/commit | ~77 ms | ≈ 0.64 ms |
| UI pass + loop wakeups | ~40 ms | |

The UI pass is skipped when the OSD is hidden. Decoder drops were 0 in every run.

## What changed

### 1. Pipelined DRM loop (`ember-app/src/kms/mod.rs`)
- **Drawing ahead.** One flip is still in flight at a time. While it waits for its vblank and the
  GPU is still rendering, the next frame is drawn, `eglSwapBuffers`'d and locked as `queued`.
  It is committed the moment the pending flip completes, so the frame period becomes
  max(CPU, GPU) instead of CPU + GPU. At most three buffers are locked: on screen, pending and
  queued.
- **Where it stays serial:**
  - while video plays, because mpv paces its render call and needs `report_swap` after each flip;
  - before a modeset;
  - during the half-rate crossfade (item 2).
- **Resets.** Hotplug and resize drop the queued frame. A flip timeout commits the queued frame.
- **Diagnostics in `--stats`:**
  - `hist` / `hist total`: flip-interval histogram in vblanks;
  - the main thread's CPU split: frames, mpv render, swap, warm;
  - the wakeup count by source.

### 2. Idle crossfade
- **Half rate.** The Home spotlight's *auto-cycle* crossfade (`App::only_crossfading`) runs at
  half rate when nothing else is moving: one frame per two vblanks, each frame started 9 ms
  after a flip. A crossfade started by a key still runs at 60 fps. The fade itself is
  unchanged: same 500 ms, same curve, 15 steps instead of 30 for a slow opacity change.
  `EMBER_KMS=fullrate` turns it off.
- **Prefetch no longer redraws.** Images that were only prefetched (the next spotlight
  backdrop and logo) no longer trigger a redraw when their decode lands (`images.rs`
  `Loading { wanted }`). That removed stray frames between fades.
- **uevent filter.** The netlink socket has a classic-BPF filter that lets only `change@…`
  messages through (`kms/wake.rs`).
  - **Cause:** the remote's dongle re-enumerates every ~1.5 s and woke the idle loop ~12×/s.
  - **Effect:** now ~2.4×/s.
  - **Hotplug still works:** a DRM hotplug is a `change` uevent. Synthetic `HOTPLUG=1` events
    still pass.
- **Half-rate pacing:** histogram above. The few 3v/4v intervals are the one frame per fade
  that builds the F1 layer (~30 ms of GPU, as PERF.md notes). The other steps land on every
  second vblank.
- **Not changed:** the per-frame cost of a crossfade frame (~3.6 ms main-thread CPU: app
  0.8 ms, renderer submit 1.7 ms, swap/commit 1.1 ms). The CPU governor is `ondemand`, so these
  short bursts run at low clock.

### 3. Playback CPU
- **Where the time goes.** Per-thread numbers are in the table. With the OSD hidden, the
  main-thread cost is almost all inside mpv:
  - mpv's render call (EGL dma-buf import + GL composite): ≈ 2.7 ms per frame;
  - our swap/commit: ≈ 0.65 ms;
  - our UI pass was already ~0.1 ms.
- **Change:** the UI pass is now skipped entirely when nothing is drawn (`Renderer::is_empty`).
  That had a negligible effect.
- **mpv options.** I did not test any mpv options. Interpolation is off and video-sync is
  `audio` (mpv defaults, not set by ember-player). The demux thread never appeared in the
  per-thread samples (below one tick per 30 s), so the 96 MiB cache costs nothing measurable.
- **Run conditions.**
  - Audio mode: the Pi default, Passthrough (no stored `audio_output`).
  - Source: local files. The Trex network stream (integrate's original 25.5 % case) was not
    re-measured.
  - VO drops of 3–8 appear in the first seconds of each run, in both base and final. There
    were 0 decoder drops.
- **Below 20 %:** 1080p H.264 + AC-3 (passthrough), at ~15 %.
- **Above 20 %:** 1080p H.264 + **AAC 5.1**.
  - Base: 20.4 %.
  - Now: ~23 %.
  - **Cause:** mpv's `core` thread decodes AAC (~5 %). Since the atmos worker's change it also
    re-encodes multichannel audio to AC-3 for the soundbar (Settings "HDMI Auto" /
    "Passthrough" for non-AC-3 sources). Measured with the final binary:
    - with `EMBER_MPV_OPTS=af=` (filter off): 20.2 % total, core 7.8 %;
    - default: 24.2 % total, core 11.3 %.

    That is an audio-path decision, not UI cost.
  - **What would get it under 20 %:** zero-copy video on the VI plane (DRM_DISPLAY_V2 / not the
    GL render API), which removes mpv's ~6.5 % render share. That is out of V1 polish scope.

### 4. WebP
- **Decoding:** the image crate's `webp` feature is on.
  - The decoder sniffs content (`with_guessed_format`), so stale extensions work.
  - Decoding stays on the `ember-img-*` worker threads.
- **App side:** `art.rs` no longer hides `.webp` paths, and treats downloaded `.webp` as drawable.
- **Tests:** a WebP decodes as `.webp`, `.jpg` and with no extension. An ignored test
  (`EMBER_WEBP_DIR=… cargo test -p ember-render -- --ignored`) decoded all 33 real provider
  files in `~/.cache/ember/{ui-art,art}` (lossy, with alpha).
- **Seen on screen:** the Home spotlight's Trakt logo for Trex movie 2163590 is WebP and draws
  (`polish/home-webp-logo.png`). Before, it fell back to the title text. On the Pi, Tulsa
  King's WebP logo showed in a live readback.

### 5. Glyphs and the OSD channel list
- **What was actually missing in real data.** I scanned every text column of the store (copy of
  `ember.db`). Figtree already covers Turkish İıĞğŞş, `·`, `–`, `…` and ¹²³⁰⁴…⁹. The missing
  characters were:
  - modifier-letter superscripts in channel names: `ᴴᴰ`, `ᴿᴬᵂ`;
  - invisible characters: U+200B, U+FEFF, U+00AD;
  - U+202F, U+2010/2011, `ʻ`;
  - `Ω`, `₩`, `✓`;
  - three CJK characters in one cast name.
- **Fix (`ember-render/src/text.rs`):**
  - one `resolve()` used by both measuring and drawing:
    - invisible characters take no space;
    - odd spaces and hyphens become plain ones;
    - modifier letters become a synthetic superscript (the base letter at 62 %, raised);
  - then Figtree, then two bundled fallbacks:
    - `NotoSans-Fallback.ttf`: a 146 KB subset with Latin Ext, Greek, Cyrillic, currency,
      punctuation, arrows and math;
    - `NotoSansSymbols2-Fallback.ttf`: 93 KB, with ✓ ✔ ★ and other symbols;
  - OFL, see `assets/fonts/noto_license.txt`.
- **Glyph cache:** keyed by font id.
- **CJK** still renders as boxes. It wasn't worth a multi-MB font for one cast name.
- **OSD channel list:** the number column is as wide as the widest channel number. Logos and
  names move right only when needed.
  - The sample state now has channels 10425/10426 with ᴴᴰ / ᴿᴬᵂ / Ω / ✓.
  - Shot: `polish/osd-channels-glyphs.png`.

### 6. `InfoScreen::set_view`
`set_view` already existed when I got to it (added at 20:04 by the cast worker), and the shell
uses it. I added a test: focus deep in a season survives a refresh, clamps when the season
shrinks, and falls back to a button when seasons vanish.

### 7. Clippy
`cargo clippy --workspace --all-targets` is clean. The fixes:
- `rotate_left` in `Color::argb`;
- `as_chunks` in `layer.rs`;
- the dead `Gpu::get_proc_address` removed.

I ran rustfmt only on the files I own and changed. The workspace was not `cargo fmt`-clean
before this work, and other workers' files are untouched.

### Coordinator / owner requests handled on the way
- **Keyboard backdrop:** `tokens::DIM_BG_STRONG` (`#14171CF5`, 96 %) behind the on-screen
  keyboard. `DIM_BG` is unchanged, and the fade-in is kept. Measured over a white poster:
  236 → 28. Shot: `polish/keyboard-over-trex.png`.
- **Poster-wall peek row** (`ember-ui/src/jellyfin/wall.rs`, used by Jellyfin and the Trex
  results wall):
  - the top of the next row is drawn down to the canvas bottom, under a vertical gradient to
    `c::BASE`;
  - it is never focusable: `VISIBLE_ROWS` stays 2, plus `PEEK_ROWS` = 1;
  - it moves with the same scroll tween;
  - the fade scales out as the last row scrolls in, so there is no fade under the last row;
  - drawing stays bounded at ≤ 4 rows;
  - `wanted()` loads the peek row, and the rows to come are prefetched;
  - the gradient is a plain non-opaque overlay at the end of the draw list;
  - **on the Pi:** a wall scroll ran at 96.3 % 1v with GPU ≤ 13.3 ms. The wall pages render
    in direct mode, because they have no large leading quads to cache. I did not measure
    whether that was also true before;
  - shots: `polish/wall-jellyfin-{top,mid,last}.png`, `polish/wall-trex-search.png`.
- **Settings › Audio Output:** each option has a hint line:
  - HDMI Auto: decoded, multichannel as DD 5.1;
  - Passthrough: AC-3/E-AC-3 bitstreamed, the rest as DD 5.1;
  - Stereo PCM: 2.0 PCM.

  Shot: `polish/settings-audio-hints.png`.
- **Player secrets:** `Start.secrets` = `cfg.secrets()` goes into `ember_player::Config.secrets`.
  mpv logs and errors are then exact-scrubbed of the provider host, users and passwords.
- **Desktop hwdec:** `hwdec=vaapi,vaapi-copy,auto-safe` for the desktop profile, set from
  ember-app.
  - **Why `vaapi-copy` is second:** with the GL render API, `vaapi` has no interop here,
    because the render context is given no Wayland/X11 display. mpv then fell through
    auto-safe's Vulkan and CUDA probes.
  - **Check:** a 10 s `--desktop --play` uses `vaapi-copy`, and the log has no Vulkan or CUDA
    hwaccel errors.
  - **Left over:** one `Cannot load libcuda.so.1` line is printed at library init, before
    playback starts.

### Review findings closed (docs/reports/review.md)
- **F2:**
  - **Player path:** secrets as above.
  - **App error prints:** every app error print that can carry server text now goes through
    `scrub()` (`ember_player::scrub` with the config's secrets):
    - player, play and art download;
    - sync, details, my list, audio output, mark watched, history;
    - home, jellyfin wall, trex, trex search, live, live groups, live channels.
  - **Renderer:** the decode-failure line prints only the file name.
  - **Not scrubbed:** the config, sounds, remotes and volume prints, which carry local errors
    only.
- **F3:**
  - **Renderer:** a failed decode is retried on a request after 60 s. It is logged only the
    first time.
  - **`Art::resolve`:** re-checks that a sync-dir path still exists, and re-resolves or
    downloads it if not.
  - **Tests:** an app test and the renderer change.
- **F7 (decode side):**
  - **Decode limits:** ≤ 8192×8192 and ≤ 128 MiB per allocation, plus a guard on the RGBA copy.
  - **Test:** a 8193-px image is rejected.
  - **Not done:** the download-size cap is in `ember_data::art::fetch`, which is not my crate.
- **F12:** `Shell::next_deadline` includes `Player::restart_deadline()`, and `tick` drains the
  player when it is due, so live restarts run on time.

## Screenshots (docs/reports/polish/)
| File | What it shows |
|---|---|
| `wall-jellyfin-top.png` | Jellyfin Movies (real data) at the top |
| `wall-jellyfin-mid.png` | Jellyfin Movies mid-list |
| `wall-jellyfin-last.png` | Jellyfin Movies at the last row |
| `wall-trex-search.png` | A Trex search ("the") result wall |
| `keyboard-over-trex.png` | The on-screen keyboard over the Trex page |
| `osd-channels-glyphs.png` | The live OSD channel list: 5-digit numbers, superscripts, Ω, ✓ |
| `settings-audio-hints.png` | Settings › Audio Output with the hint lines |

## Verification
- `cargo test --workspace`: all pass. New tests:
  - render: WebP, size limit, glyph coverage, normalisation;
  - ui: `set_view`, peek-row bounds;
  - app: pruned art.
- `cargo clippy --workspace --all-targets`: no warnings.
- Pi: the final binary is `~/polish/ember-app-final2`. `ember-app-final` is the same build without the late F2, logging and desktop-hwdec changes, and it produced the main table. The scripts are `~/polish/pm.sh`
  (idle/scroll/focus/xfade), `play.sh` and `thr.sh` (per-thread).

## Hands-on for the owner (at the projector)
1. **Pipelined loop:** scroll Home rows and walls quickly. Look for tearing, a stutter, or a
   frame shown out of order. `EMBER_KMS=serial` gives the old loop for comparison.
2. **Idle auto-cycle crossfade (half rate):** watch it next to one started with Left/Right,
   which runs at 60 fps. If the difference is visible, run with `EMBER_KMS=fullrate`.
3. **Poster walls:** check the peek row and the fade on Jellyfin and on Trex search results.
4. **Live OSD channel list:** check 5-digit numbers and names with ᴴᴰ / ᴿᴬᵂ.

## Left / notes
- **Idle with the spotlight cycling** meets ≤ 1 %, with a thin margin of 0.8–0.97 % over three
  runs. Next levers:
  - reuse the vertex/batch data when only the mix weight and text alpha change;
  - the `ondemand` governor, a system setting.
- **AAC 5.1 playback** is above 20 % because of software audio decode plus the AC-3 re-encode
  (see item 3).
- **The USB dongle still re-enumerates.** The `change@` uevents it emits still wake the loop
  ~2×/s.
- **F7's download cap** belongs to ember-data.
