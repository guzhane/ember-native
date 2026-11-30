# Review 2: the areas the first review skimmed, plus newer code

Second-pass correctness and robustness review, 2026-11-30. It covers the "Not reviewed in depth" list of
`review.md` and the code added since:

- **Render and frame pipeline:** ember-render `renderer.rs` and `layer.rs` (layer cache, occlusion culling,
  `present_over`) and the `kms/` frame pipeline.
- **Data layer:**
  - ember-data store SQL: write, read, migrations, WAL handling, `maint.rs` purges;
  - `catalogue.rs` and `rows.rs`;
  - the Trakt and MDBList auth and quota paths.
- **Newer code:**
  - ember-app `idle.rs`, `boot.rs` and the display-power and loading parts of `shell.rs`;
  - ember-input `claim.rs`, `wake.rs` and `volume.rs`;
  - the ember-sfx pre-roll and hold;
  - ember-splash.

The Pi was used read-only (journal, cache sizes). Each finding is marked **verified** (a test or command
reproduced it) or **inspection** (read only).

## Summary

The newer code is careful: pure state machines with unit tests, bounded waits, non-blocking audio. Most of the
first review's findings have landed. One real 24/7 bug is live on the appliance, in the app's art downloads.
It was found from the Pi journal and fixed.

| # | Sev | Where | Finding | Status |
|---|-----|-------|---------|--------|
| 1 | medium | ember-app/src/art.rs `run` | Retries of failed art downloads were silently dropped. The URL stayed `Pending` forever, and `Shell::busy()` stayed true | **fixed** (1731668), verified |
| 2 | low-med | ember-data/src/store/maint.rs | `trex_episodes` was never purged. It kept episode rows, and through `art_refs` their thumbnail files, for shows long gone | **fixed** (8c4cba9), verified |
| 3 | low-med | ember-data/src/art.rs `fetch` | No download size cap: the body is buffered whole (first review's F7, download half) | **fixed** (6c78dae), verified |
| 4 | low | ember-app/src/art.rs + shell.rs | A failed art download is retried only when something re-maps the view; no timer does it | open, inspection |
| 5 | low | ember-data/src/clients/mdblist.rs:166-184 | No circuit breaker: after a 429, a 401 or a network failure, every further lookup in the pass still spends a request from the daily budget | open, inspection |
| 6 | low | ember-app/src/shell.rs:611 | The "turned on with its own remote" poll is armed only if CEC knows the power state at the moment of standby | open, inspection |
| 7 | low | ember-data/src/clients/trakt.rs:271-304 | A network failure or 5xx during token refresh is reported as `Auth("… log in again")` | open, inspection (path unused by the app) |
| 8 | low | ember-data/src/clients/trakt.rs:268-277 | A refresh whose response body is lost after Trakt rotated the token locks the account out | open, inspection, inherent |
| 9 | low | ember-data/src/sync.rs:823-831 | A 200 with an empty Jellyfin library replaces the local library (and its watch state) with nothing until the next sync | open, inspection |
| 10 | low | ember-app/src/art.rs | `Art.state` keeps an entry for every URL ever resolved, and `ui-art/` is trimmed only at start | open, inspection |

## 1. Art download retries were dropped (medium, fixed, verified)

`Art::resolve` retries a failed URL after a backoff (10 s, 20 s, … 1 h). It does this by sending the URL to
the download thread again, marking it `Pending` and bumping `pending`. The thread's loop deduplicated
incoming URLs with a `seen: HashSet` that was never cleared. So the retry was ignored, and no result ever
came back:

- the card stayed blank for the life of the process;
- `Art::pending()` never returned to 0, so `Shell::busy()` stayed true. That blocks `--shot` until its 60 s
  give-up and keeps the latency "settled" report from ever firing;
- `settle_art` always fell back to the 400 ms `ART_SETTLE` timeout instead of re-mapping as soon as the
  downloads were done.

**It is live on the appliance.** The Pi journal shows `ember: art: art: error sending request` twice in
every boot over the last three days, at the first frame, before the network is up. The app never retried those
two URLs. The pruned-sync-art path (first review's F3 fix) also re-requests through
`resolve`, so it hit the same drop whenever that URL had been fetched by the app before.

- **Verified:** the new test `art::tests::failed_download_is_retried` points at a closed local port. It
  failed before the fix (`pending` stuck at 1 after the retry) and passes after it.
- **Fix:** remove the URL from `seen` when its job finishes. In-flight dedup stays.

## 2. `trex_episodes` grew without bound (low-medium, fixed, verified)

Every `get_series_info` (any show opened, or detail-fetched for Home) writes its episodes, and nothing deleted
them:

- `purge_caches` removed a show's `trex_details_cache` row but left its episodes;
- `art_refs` reads every `trex_episodes.thumb`, so the thumbnail files were also kept out of the art prune.

**Fix:** `purge_caches` now also deletes the episodes of shows that are not in the live catalogue
generation.

- The purge goes by catalogue membership, never by age, because `record_progress` and Continue Watching
  (`trex_next_episode`) depend on those rows.
- It also keeps any show that `watch_history` points at.
- **Verified:** the new test `purges_episodes_of_shows_gone_from_the_catalogue` checks three things:
  - an in-catalogue show whose details row is older than `PURGE_AFTER` keeps its episodes;
  - a show that left the catalogue loses them;
  - a show in the watch history keeps them.
- The sync log line now counts episode rows too.

## 3. Image downloads had no size cap (low-medium, fixed, verified)

`art::fetch` (used by sync and by the app's art thread) did `resp.bytes()`, buffering any body whole, and then
wrote it to the SD card. The first review's F7 limited the decoder; the download stayed open. Provider icon
URLs can point at any host.

- **Fix:** a 16 MB cap (`art::MAX_BYTES`). A larger `Content-Length` is refused up front. A body without
  one is read in chunks and abandoned once it passes the cap, and no file is written.
- **Verified:** `art::tests::oversized_downloads_are_refused` covers a cap+1 body with and without
  `Content-Length`, plus a normal one.

## 4. A due retry waits for a re-map (low, open, inspection)

After fix 1 the retry really happens, but only when something calls `Art::resolve` for that URL again, and
that needs a re-map. These trigger one:

- another download landing;
- a sync change;
- navigation.

A failed `poll` returns false, so nothing re-maps by itself. On an idle Home screen where every other image is
already there, a card that failed at boot stays blank until the owner presses a key. That is usually soon
after boot.

**Possible fix:** `Art::next_retry() -> Option<Instant>` (the earliest due `Failed`), fed into
`Shell::next_deadline`, and `tick` calls `remap_visible` when it passes.

## 5. MDBList has no circuit breaker (low, open, inspection)

In `Mdblist::lookup`, `mdblist_use` counts the request before `fetch`. A 429 (MDBList's own limit), a 401
(revoked key) or a network error returns `Err` without caching anything. Callers (`ensure_details` for every
Home item, Info requests) go on to the next title, and each one spends another request.

`DAILY_CAP` (900) bounds the cost. But after a 429 the pass keeps sending requests MDBList is already
refusing, and with a dead key the budget is used up every day for nothing.

**Possible fix:** on 429 or 401, write `meta.mdblist_block_until`, set to the next UTC day for 429 and to
about 6 h for 401. Skip live fetches until then.

## 6. The own-remote power poll may never arm (low, open, inspection)

`asleep_effects` sets `power_check` only if `display().power()` is `Some` at the moment of standby. With no
answer yet, nothing polls the projector's power while asleep. The owner turning it on with its own remote is
then noticed only on the next key, which wakes it anyway.

That can happen when the CEC adapter has no logical address: the Pi journal shows long runs of `no logical
address claimed; claiming again (attempt N)`, up to attempt 110 in the last three days.

Harmless (no stuck state), but the "turned on behind our back" path silently does nothing.

**Possible fix:** arm `power_check` regardless while CEC exists, and let `power_report(None)` keep it
running.

## 7 and 8. Trakt token refresh (low, open, inspection)

- **(7)** `ensure_fresh` maps every failed refresh, including a timeout or a 5xx after its one retry, to
  `ClientError::Auth("trakt token refresh failed (…); log in again")`. `Auth` is not transient, so a caller
  would surface "log in again" for a network blip while the token on disk is still good. Only
  `history()`/`watched()` call it, and nothing in ember-app or the sync uses them yet (Trakt device login is
  still open in README), so today it is latent. Return the `Network`/`Status` error unchanged, and keep
  `Auth` for 400/401.
- **(8)** If Trakt accepts the refresh (rotating the refresh token) but the body is lost (connection reset,
  timeout during `resp.json()`), the new token is never saved and the old refresh token is dead. Inherent in
  rotation; worth a log line that says so, since recovery is a new device login.
- The rest checked out:
  - single-flight via the async mutex plus `flock`;
  - re-read under the lock;
  - atomic 0600 save before use;
  - a manual `Debug` with tokens hidden.

## 9. An empty Jellyfin library is accepted (low, open, inspection)

The Trex catalogue has a sanity check (`catalogue::sanity_check`: 60 % drop, minimums), and Live TV refuses
an empty channel list. The Jellyfin library has no such guard:

- **What does trigger it:** `jellyfin_parents` errors only when none of the configured libraries exist.
- **What does not:** a server answering 200 with zero items, for example mid-rescan or after a permission
  change, still reaches `replace_jellyfin_library`.

Then Home's Jellyfin rows, the wall and the local played/position copy are empty until the next good sync.

**Possible fix:** keep the previous library when the new one is empty but the old one was not, or when it
dropped below 60 %, as Trex does.

## 10. App art bookkeeping grows (low, open, inspection)

`Art.state` (and `tries`) keep one entry, a URL and a path, for every URL resolved since start. Browsing
whole Trex walls adds thousands of entries. The `ui-art/` directory is trimmed to 256 MB only when the art
thread starts. Both grow only with browsing and reset on restart. The Pi currently has 23 MB of `ui-art`
(543 files).

## Checked and found sound

- **Occlusion culling and the plain layer (verified on settled frames).**
  - Desktop `--sample --shot` of six scenes with the default renderer is pixel-identical to
    `EMBER_RENDER=nocull,nocache` (`magick compare -metric AE` = 0 on all). The scenes were Home, scrolled
    rows, and the Trex page via the top menu; an Info page does not open in sample mode.
  - `capture()` skips the layer cache unless `forcecache` is set, so that comparison tests culling only.
  - `EMBER_RENDER=forcecache,check` reports `psnr=inf max-diff=0` for every plain-layer build and hit.
  - The crossfade mix, the overlay fold, `warm` and `present_over` did not run in these shots. They were
    checked by inspection only.
  - Texture-name reuse is handled: `finish_frame` → `evict` → `forget_textures` drops any layer that sampled
    a deleted texture.
  - A glyph atlas reset or a scale change bumps `tex_gen`, which flushes both layers.
  - The crossfade index math in `plan` stays in bounds, because the `starts_with` hit is checked first.
- **`present_over`:** it never uses layers, and it resets foreign GL state before drawing.
- **KMS pipeline:**
  - at most on-screen + pending + queued buffers are locked, and `can_draw` refuses while one is queued;
  - a flip error clears `dirty`, so the loop cannot spin;
  - `FLIP_TIMEOUT` unwedges a lost flip;
  - nothing is drawn while asleep.
  - A failing `modeset` or `swap` returns an error from `run` and ends the process. `ember.service` has
    `Restart=always`, `RestartSec=1` (tools/pi/ember.service:59-60), so it comes back within ~1 s.
- **Store SQL:**
  - generation fill and flip is chunked, with the flip done in one small transaction;
  - migrations run one transaction each;
  - `journal_size_limit`, TRUNCATE-then-PASSIVE checkpoints and the purges are all in place;
  - `NOT IN` subqueries are over `INTEGER PRIMARY KEY` columns (no NULLs);
  - the reads checked (rows.rs lookups, Continue Watching, the details paths) take ids through
    `parse().unwrap_or(-1)` or `let Ok(..) else continue`.
  - The search index text starts with `\n`, so `bytes[at - 1]` cannot underflow.
  - `parse_iso8601` and `tmdb_size` slice only at checked boundaries.
  - `rows.rs` `rotate` and `trim8` are in bounds for every length.
- **`catalogue.rs`:**
  - category failures count toward the sanity check;
  - a missing VOD side trips the 60 % drop rule;
  - separators are skipped;
  - curation is order-stable.
- **ember-input:**
  - **`claim.rs`:** every `Reclaim` is followed by `issued`, `busy` or `failed` in `cec.rs`, so it cannot
    hot-loop.
  - **`wake.rs`:** the retry window is bounded (12 attempts).
  - **`volume.rs`:** the in-flight bound covers a lost transmit result, and the queue is drained on every
    wake.
- **ember-sfx:**
  - the PCM is non-blocking, and waits are ≤ 10 ms;
  - a stall is closed after 750 ms;
  - mute is a handshake with a 200 ms bound (the first review's F5 is fixed);
  - pre-roll silence is dropped on close;
  - the mixer is capped at 4 voices.
- **Idle and boot:**
  - standby never runs with a session:
    - Power stops playback first (`power_key`);
    - Settings, and with it "Turn off projector", cannot open over the OSD: `ignored` returns early while
      the OSD is on top (shell.rs:652, committed tree), and the OSD is a modal layer, so `Key::Menu` and the top menu
      never reach `Route::Settings`;
    - the idle timer is blocked while a session runs;
  - a key while asleep is swallowed only as the wake;
  - the loading overlay is capped at 2 s after its first drawn frame.
- **ember-splash:**
  - `DRM_IOCTL_MODE_CLOSEFB` = `0xC00864D0` matches `_IOWR('d', 0xD0, 8)`;
  - the painter bounds-checks every pixel for modes smaller than 1080p;
  - the hold file is removed on every exit path;
  - ember-app ignores a stale hold after 6 s or once the pid is gone;
  - the 120 s give-up returns the console.

## Not reached

- `store/read.rs` was read selectively: the panic-prone patterns, Continue Watching and the details paths.
  It was not read line by line.
- The EPG store, apart from its purge SQL.
- `kms/output.rs` modeset and plane code, `kms/gpu.rs` and `kms/wake.rs`.
- ember-render `cull` and the draw internals of `renderer.rs`: covered by the pixel comparisons only.
- `people.rs`: the Trakt path that runs in production (cast and logos) and its 429 handling.
- The startup Jellyfin probe: `jellyfin not reachable: connection failed` appears 14 times in the Pi
  journal, the same class as finding 1 (network not up at boot). It was not checked whether the base URL
  is resolved again before the next request or the 05:00 sync.
- `text.rs` (glyph atlas) internals, beyond its reset path.
- The ember-sfx WAV parser bounds. Its input is embedded and decoded at start, so a bad file fails
  `Sfx::new`.
- No on-device runs were needed: all three fixes are verified by desktop tests, and `cargo test --workspace`
  passes (including other workers' uncommitted changes in the tree). The Pi was used read-only and the
  display lock was not taken. The fix for finding 1 shows
  on the Pi once the app is redeployed: the two boot-time art failures should be followed by successful
  retries.
