# Soak test (2026-11-30)

Scripted soak of ember-app on the Pi (eMMC appliance, lean Mesa). The test asked whether 24/7
operation leaks memory, threads, fds or provider sockets, grows the WAL, or gets stuck.

- **Build:** HEAD 734ba61 (review2's 24/7 fixes) + `--no-cec` (653bb9d) for run 1.
  Run 2 used the same build plus the heap fix below (now in HEAD 8fd0b11).
- **Instance:** ad hoc, started by `deploy-app.sh run --no-report --no-power --no-cec --stats
  --idle-standby-secs 45`, with the real config and DB so the syncs run. Jellyfin was never played.
- **Restore:** `watch_history` and `my_list` were restored from a backup taken before each run
  (the Trex test plays added one history row). `live_favourites` was not changed.
  ember.service was restored after each run.
- **CEC:** no frame was sent to the projector. The `--no-cec` instance never opens `/dev/cec0`, and
  its standby and wake each log `no adapter; ignored`. Without that flag, a key that wakes the
  display sends `<Image View On>`, as an unregistered device when no logical address is claimed.
  That is exactly what a test run with the projector off must not do. The bus still fails
  polling (`tx_status=0x0022`), as before.

## Method

A driver on the Pi (detached, writing keys to the FIFO and closing the loop on the log) repeats
one cycle of about 5.5 minutes:

1. Home: Spotlight Info, then row items with Info and Back.
2. Jellyfin wall: Info key and Back only. OK is never pressed inside the page, and a watchdog
   aborts if `playing (Jellyfin` ever appears in the log.
3. Trex: Info on the New releases and Trending rows; search for "the" on the keyboard; Info on a
   result; Back clears the search; then **Trex VOD play for 25–45 s** and Stop.
4. Live: a different category card each cycle, browsing inside the group, then **Live play for
   25–45 s** and Stop.
5. A **forced full sync** (Settings → Refresh Library & Catalogue, which also refreshes the EPG)
   on one cycle.
6. Idle until the **45 s idle standby** (no frames are drawn), then a key wakes it. That key is
   swallowed as designed.
7. A quiet snapshot on Home at the end of the cycle.

A sampler logged one row every 2 min (`run*-samples.csv`). The driver also took one-shot
snapshots mid-play, 10 s after each stop, while asleep, and at the end of each cycle
(`run*-snapshots.csv`). Columns: RSS/PSS/Pss_Anon/Pss_File (smaps_rollup), threads, fds, CPU
seconds, GPU texture MB (`--stats`), ember.db/WAL/SHM size, art cache size, player threads, TCP
sockets (total, to the Xtream host, other, CLOSE-WAIT), MemAvailable, and log lines/error lines.
No host names or IPs are recorded.

- **Run 1:** 17:28–18:01, 5 full cycles plus the start of a 6th, with the forced sync in cycle 3.
  It was cut from the planned 1 h to hand the Pi to the latency worker.
- **Run 2 (confirmation of the fix):** 18:44–18:57, 1 full cycle plus a partial one, with the
  forced sync in cycle 1. A trial cycle before run 1 checked the script.

## Results

Quiet point at the end of each cycle (Home, awake, nothing playing):

| | Pss_Anon | RSS | threads | fds | TCP | WAL | textures |
|---|---|---|---|---|---|---|---|
| run 1 start | 32.0 MB | 61 MB | 10 | 33 | 3 | 84 KB | 0.2 MB |
| run 1 cycle 1 | 36.6 | 74 | 10 | 30 | 0 | 233 KB | 62 |
| run 1 cycle 2 | 63.8 | 103 | 10 | 31 | 0 | 233 KB | 56 |
| run 1 cycle 3 (after the forced sync) | **238.8** | **278** | 10 | 31 | 0 | 8 KB | 57 |
| run 1 cycle 4 | 68.4 | 108 | 10 | 31 | 0 | 136 KB | 59 |
| run 1 cycle 5 | 49.2 | 89 | 10 | 31 | 0 | 136 KB | 57 |
| run 1 end | 38.6 | 78 | 10 | 33 | 0 | 136 KB | 62 |
| run 2 cycle 1 (after the forced sync, fixed) | **37.1** | **75** | 10 | 31 | 0 | 8 KB | 62 |

- **No leak trend.** Pss_Anon at the quiet points goes up and down (36 → 64 → 239 → 68 → 49 → 39
  MB) instead of growing monotonically. The highs are freed memory that glibc kept in its
  arenas, not live data (see the fix). Threads return to 10 after every playback (19 while
  playing). fds are 30–33 at every quiet point (40–46 right after a stop while art downloads
  finish).
- **Sockets.** Zero TCP sockets at every quiet and asleep point, and zero to the provider after
  every stop (one while playing). Never a CLOSE-WAIT. The 9–16 sockets seen right after a stop
  or during browsing are art downloads to image hosts on port 80, and they close.
- **WAL.** The full sync took the WAL to **184 MB**, then truncated it to 8 KB when it finished. It
  stays at 100–233 KB otherwise. ember.db stayed at 32.5 MB.
- **GPU textures** stayed in 56–64 MB (the LRU cap). **Art cache** grew 66 → 72 MB over the run
  (capped at 256 MB by `art.rs`). The live ui-art dir is ~100 MB now.
- **CPU:** 200 s over 33 min in run 1. Most of it was the 10 plays; the forced sync cost ~16 s.
- **Standby/wake:** reached and woke in every cycle; no frames are drawn while asleep.
- **No stuck states:** every play started and every Stop logged `stopped at` within 15 s, with
  mpv destroyed in 255–482 ms.
- **Log errors:** `art: error sending request` 17×, from image hosts that do not answer; the
  retry deadline from review2 applies. One Live channel in the test rotation (912822) is dead
  at the provider (`unrecognized file format`): the retry back-off ran 1 s … 10 s and Stop
  cleaned up. No panics.

## Fix: freed heap parked after syncs and playback (in HEAD 8fd0b11)

- **Problem.** After a full sync, ~200 MB of freed heap stayed resident (RSS 278 MB, Pss_Anon
  239 MB) until the next image batch called `malloc_trim`. On the appliance that means all
  night after the 05:00 sync, and far over the 80 MB target. After a playback stop, 30–70 MB of
  mpv buffers stayed resident the same way (105 MB RSS through idle standby after a Live stop).
- **What changed.**
  - `ember-data` sync calls `malloc_trim(0)` after every full pass, every guide pass and every
    request.
  - The shell trims right after mpv is destroyed on Stop.
  - `get_live_streams` (every channel of every country in one answer) is parsed straight into a
    six-field `LiveStream` instead of a `serde_json::Value` tree. That was the single +95 MB step
    in the sync's RSS timeline.
- **Confirmed (run 2):**

| | before (run 1) | after (run 2) |
|---|---|---|
| RSS peak during the forced sync (`--stats`, 5 s) | 272 MB | **128 MB** |
| Pss_Anon after the sync finished | 238.8 MB | **37.0 MB** |
| Pss_Anon 10 s after a Trex stop | 59–105 MB | **35.3 MB** |
| Pss_Anon 10 s after a Live stop | 36–73 MB | **35.4 MB** |

`cargo test --workspace` and clippy pass. A new test covers Live rows with mixed number/string
ids and extra fields.

Commit note: these hunks were briefly staged in the shared index while the latency worker
committed, so they landed inside commit 8fd0b11 ("EMBER_LATENCY key-to-flip log…"), whose
message does not mention them. History was not rewritten.

**Not yet installed:** the live `/opt/ember/bin/ember-app` is still the earlier build. Install a
build from HEAD with `install-service.sh --push --bin build/pi/ember-app`.

## Passive monitor for the live service

`ember-monitor.timer` runs `/opt/ember/bin/ember-monitor` every 10 min as the ember user, at idle
CPU/IO priority in `ember_side.slice` (~0.3 s CPU per run). It is installed by
`install-service.sh` and is on while ember.service is enabled. It is installed and running on the
Pi now. It writes one CSV line to `~ember/.local/state/ember/monitor.csv`, which rotates to
`monitor.csv.1` past 1 MB (~7 weeks):

`time, uptime_s, active, pid, restarts, rss_kb, pss_kb, pss_anon_kb, threads, fds, cpu_s,
tcp_all, tcp_provider, tcp_closewait, db_kb, wal_kb, art_kb, mem_avail_mb`

Read it with `ssh ... 'column -s, -t ~/.local/state/ember/monitor.csv | tail -20'`.

## Left open

- **Duration.** The runs were short: about 33 min (run 1) and about 13 min (run 2), against the
  planned 1 h, to keep to the Pi schedule. The monitor CSV of the live service is the long-run
  check. In a week, look for Pss_Anon and fds trending up, and tcp_provider > 0 while nothing
  plays.
- **mpv demuxer cache.** RSS grows ~10 MB per 5 s while a movie plays (85 → 180 MB in 50 s). No
  `demuxer-max-bytes` is set, so mpv's defaults apply (150 MiB ahead + 50 MiB back), and a long
  movie can reach ~280 MB RSS. It is bounded, but consider `demuxer-max-bytes=64MiB` /
  `demuxer-max-back-bytes=16MiB` for the 2 GB Pi. That is a playback decision, not changed here.
- **WAL peak.** The full sync rewrites the catalogue into a 184 MB WAL, which means ~180 MB of
  eMMC writes a day. Batching the rewrite with intermediate checkpoints would lower it.
- **M_ARENA_MAX** was not changed. The trims cover the parked memory; capping the arenas could
  lower the playback-time peak further but may cost decoder throughput.
- Only playback, navigation, sync and standby paths were exercised. The hotplug, the real
  remotes and an overnight daily sync were not.

Raw data: `run1-samples.csv`, `run1-snapshots.csv`, `run2-samples.csv`, `run2-snapshots.csv`.
