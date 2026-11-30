# SPEC §8.2 responsiveness, measured end to end on the Pi (2026-11-30)

SPEC §8 criterion 2: opening Info, toggling Cast, filtering/searching Trex VOD and opening the
Audio/Subtitle pickers respond in **≤ 30 ms**. The SPEC table is tighter: Info ≤ 30 ms,
search/filter ≤ 20 ms, pickers ≤ 15 ms. Earlier numbers covered only the DB queries. These
numbers run from the key press to the vblank that first scans out a frame showing it.

## Method

- **Instrumentation:** `EMBER_LATENCY=1` (`crates/ember-app/src/latency.rs`, docs/pi-app.md).
  - The key is stamped when it enters the loop's inbox, the same path the remotes use.
  - The end point is the kernel timestamp of the page-flip event for the first frame drawn
    after the key was handled. All of these actions are synchronous in the shell, so that frame
    already shows the result. Posters and cast photos decode later; the `settled` column
    covers them.
  - Each key also records the CPU clock when it arrived and where it landed (`at=`).
- **Setup:** the dev Pi on the eMMC, 1080p60, lean Mesa, real data (Trex ≈ 23k movies and
  6.6k series, Jellyfin 147 items).
  - Ad-hoc runs used `--no-report --no-power --no-cec --no-sync --idle-standby-secs 0`.
    `--no-sync` stops a sync from re-mapping pages under the script.
  - UI sounds stayed on, since `sound()` runs in the key handler.
- **Driving:** scripted keys through the deploy FIFO, about 1 s apart.
  - A guard checked each key's `at=` tag and aborted on drift. Labels came from FIFO `mark` lines.
  - Cold means the first open of an item in a fresh process: images are not in memory, mostly
    on disk.
- **Columns:** totals are p50 / p95 / max in ms.
  - `CPU part` = queue + handle + wait + draw + present + swap, as medians.
  - `flip` = commit until the vblank (GPU work plus vblank alignment).
  - `GPU` comes from a separate `EMBER_GPU_TIMING=1` run (glFinish, which serialises CPU and GPU).

## Results (governor `ondemand`, as shipped)

| Action | n | p50 | p95 | max | handle | CPU part | flip | GPU | target |
|---|---|---|---|---|---|---|---|---|---|
| Home → Info, movie, cold (2 runs) | 42 | 33.0 | 47.7 | 49.2 | 1.9 | ~8 | 24.4 | 22.1 | 30 |
| Home → Info, movie, warm | 20 | 34.9 | 45.6 | 46.9 | 2.4 | ~9 | 25.1 | | 30 |
| Home → Info, show, cold | 22 | 30.0 | 42.9 | 171.4 | 5.6 | ~10 | 19.6 | | 30 |
| Home → Info, show, warm | 20 | 40.8 | 47.8 | 59.4 | 5.8 | ~17 | 25.3 | | 30 |
| Cast on (show Info), cold + warm | 42 | 24 | 31 | 33 | 0.0 | ~5 | 18 | 10.0 | 30 |
| Cast off, cold + warm | 42 | 24 | 34 | 124 | 0.0 | ~8 | 16 | 11.4 | 30 |
| Trex search typing (live keyboard) | 19 | 73.7 | 86.4 | 86.4 | 18.2 | ~50 | 26.2 | 16.5 | 20 / 30 |
| Trex search, Delete | 10 | 62.0 | 77.7 | 77.7 | 12.6 | ~41 | 23.3 | | 20 / 30 |
| Trex Category filter (apply) | 22 | 42.5 | 82.2 | 87.0 | 10.9 | ~25 | 18.1 | 9.6 | 20 / 30 |
| Trex Year filter (apply) | 22 | 32.6 | 59.6 | 70.7 | 7.4 | ~16 | 17.0 | | 20 / 30 |
| Category/Year picker open | 44 | 37.1 | 63.2 | 89.0 | 0.0 | ~12 | 22.1 | | |
| Jellyfin wall scroll (down/up/right) | 30 | 34.6 | 47.0 | 51.9 | 0.0 | ~13 | 19 | | |
| OSD Audio picker, Trex VOD playing | 22 | 60.7 | 74.6 | 80.9 | 0.1 | ~33 (video 20.8) | 17.9 | | 15 / 30 |
| OSD Subtitle picker, Trex VOD playing | 22 | 73.4 | 82.5 | 85.5 | 0.2 | ~40 (video 21.1) | 21.5 | | 15 / 30 |
| OSD picker close (Back) | 44 | 64.3 | 82.5 | 83.1 | 0.1 | | 17.6 | | |
| (Back from Info to Home, not in §8.2) | 104 | 52.5 | 73.9 | 83.6 | 0.0 | ~20 | 30.9 | | |

`settled` (the last poster or cast photo on screen):
- warm Info: 35–41 ms;
- cold Info: p50 0.25–1.2 s, max 1.9 s (cast discs and backdrops decoding, some
  downloading);
- search wall: 0.1–0.3 s.

Before the index fix, the first search or filter keystroke after start took **325–330 ms**
(`handle`).

## Why it is over 30 ms, and what was done

1. **The Trex search index was never prepared (fixed).**
   - `Store::prepare_search` exists so that no keystroke pays the index build. The app never
     called it, so the first search or filter keystroke built it: **~200 ms index + cold
     pages = 325 ms**.
   - The shell now builds it in the idle loop once Home is up, and again after every Trex
     catalogue sync (`Shell::idle`, called from both backends' idle path). On the Pi it logged
     `search index ready in 199.4 ms (idle)`.
   - Search max went from 370 ms to 86 ms.
2. **Category/Year picker closed under the remote (fixed, 83f7d21).**
   - Art settling re-maps the Trex page. `TrexScreen::set_data` then closed any open picker,
     so the next Down/OK went to the page underneath.
   - In the first scripted run this opened Info and started a Trex title.
   - The picker now stays open unless its list changed length. A unit test covers it, and the
     guarded re-run on the Pi had zero drift (44/44 keys `at=trex:picker`).
3. **CPU clock: `ondemand` with `sampling_rate` 200 ms, min 480 MHz (documented, not changed).**
   - A key that arrives after a quiet second is handled at 480 MHz. The governor needs up to
     200 ms to notice, so all the CPU work of the response runs about 3.3× slower.
   - Split by the clock at key arrival, at low clock vs high clock:

     | Action | p50 low clock (ms) | p50 high clock (ms) |
     |---|---|---|
     | Search typing | 78 | 45 |
     | Category filter | 74 | 39 |
     | Year filter | 46 | 27 |

   - A/B with `schedutil`, switched at run time inside the test window and then restored to
     `ondemand` with its tunables (checked with `cat`):

     | Action | `ondemand` p50 (ms) | `schedutil` p50 (ms) |
     |---|---|---|
     | Search typing | 74 | 48 |
     | Category filter | 42–55 | 42 |
     | Info | ~35 | ~37 |
     | Cast | ~24 | ~24 |

     Info and Cast don't change: they are GPU-bound.
   - **Proposal (owner/coordinator call):** switch to `schedutil` (Armbian:
     `GOVERNOR=schedutil` in `/etc/default/cpufrequtils`), or `ondemand` with `sampling_rate`
     about 20 ms. Idle CPU, playback CPU and the soak were all measured under `ondemand`, so
     re-check them after any change.
4. **GPU time plus vblank alignment (documented: a floor of this GL path).**
   - An Info frame is ~22 ms of GPU work: full-screen backdrop, scrims and text. That is more
     than one vblank (16.7 ms).
   - Info therefore lands at least two vblanks after the CPU part, plus however long the key
     waited for the next vblank: p50 ≈ 33 ms, p95 ≈ 47 ms. Cast frames are ~10 ms of GPU work
     and land at p50 ≈ 24 ms, p95 ≈ 31–34 ms.
   - Getting Info under 30 ms at p95 needs a cheaper Info frame on the Mali-T720 (renderer work,
     e.g. caching the backdrop and scrim layer before the first frame). That is not a contained
     fix with identical visuals.
5. **Search and filter CPU (documented).**
   - Even at full clock, a search keystroke costs:
     - ~9–15 ms in `handle`: index scan 4–15 ms, art lookup 0.2–5 ms, plus the remapped wall;
     - ~11–23 ms in `present`: renderer submit of ~950 pieces;
     - one ~16 ms GPU frame.
   - Best case is ~45 ms p50 at full clock, against the 20 ms SPEC table target.
   - Next levers: an incremental text scan (narrowing the previous hit set when the query grows);
     fewer pieces in the results wall behind the keyboard dim, which is drawn although covered.
6. **OSD pickers during playback (documented: the known video path limit).**
   - Video frames are serial (SPEC §5.6, docs/pi-app.md):
     - the key waits for the flip in flight (`wait` 0–23 ms);
     - mpv's render pass takes 13–21 ms (`video`);
     - then the OSD and the flip follow.
   - The picker itself costs under 2 ms of CPU. The 15 ms target needs the direct video plane,
     deferred to after V1.

So, against ≤ 30 ms:
- Cast meets it at p50, with p95 at 31–34 ms.
- Info sits just above it (p50 33, p95 47), bound by GPU and vblank.
- Search and filter, and the OSD pickers during playback, miss it. The causes are above: CPU
  clock and renderer cost for search/filter, the serial video path for the pickers.

## Notes on the test runs

- **Unintended playback in the first filter run** (cause: item 2). It played Trex movie
  2181450 twice, via Trex; nothing was sent to Jellyfin. It wrote one `watch_history` row,
  which was restored exactly. The OSD run's Trex playback added one row, which was deleted.
  `my_list` was never touched.
- **One-minute DB slip.** While restoring the first time, `ember.db` was a truncated copy for
  about a minute: a lock-check `ssh` had consumed the piped file. The app was stopped
  throughout. The file was re-copied, sha256-verified and passed `integrity_check`.
- **CEC.** Every run used `--no-cec`, and the logs have no wake or Active Source. The TV did not
  answer `GIVE_DEVICE_POWER_STATUS` before or after: unchanged.
- **Logs and scripts** were kept in the worker's scratchpad. The table lists every number they
  produced.
