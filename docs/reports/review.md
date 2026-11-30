# Review: ember-data, ember-player, ember-input, ember-sfx, ember-render

Independent correctness and security review, 2026-11-29. Read-only: no repo file was changed except this report.
Scratch tests live outside the repo in the session scratchpad and were built with
`CARGO_TARGET_DIR=target/review`. Each finding is marked **verified** (run) or **inspection** (read only).

## Summary

- **No critical or high findings.** The crates are careful. Every reqwest error goes through `without_url()` and then `mask_url`. `Config` has a hand-written Debug. Sync messages go through `cfg.scrub()`, which also hides the provider host. `LoadRequest` has a masked Debug. mpv log lines are masked.
- **The hard rule (SPEC §5.6) holds in ember-player.** It was verified with a local socket-counting server (see §4).
- **No memory-safety defects were found** in the unsafe code (see §2).
- The real problems are:
  - two log-masking gaps in ember-player, one of them live at the production log level;
  - an art-cache interaction that drops posters until restart;
  - unbounded cache tables;
  - a few 24/7 robustness items.

| # | Sev | Where | Finding |
|---|-----|-------|---------|
| 1 | medium | ember-player/src/mask.rs:52-71 | Jellyfin `Token="…"` is not masked; the token reaches logs at mpv level `v` and above (verified) |
| 2 | medium | ember-player/src/player.rs:628 (and ember-app/src/shell.rs:1200) | The provider host reaches the journal at the production `warn` level (verified) |
| 3 | medium | ember-data/src/art.rs:99 and ember-render/src/images.rs:140 | Sync prunes art files the UI still points at; the renderer caches the failure forever, so posters vanish until restart |
| 4 | medium | ember-data/src/store/schema.rs:127,147,151 | `trex_details_cache`, `mdblist_cache` and `trakt_cache` are never purged |
| 5 | low-med | ember-sfx/src/lib.rs:160, output.rs:26,58 | `set_muted` blocks the UI thread with no timeout behind a blocking ALSA write |
| 6 | low-med | ember-data/src/store/mod.rs:78,130 | WAL: PASSIVE-only checkpoints and no `journal_size_limit`, so the WAL file stays at its high-water mark |
| 7 | low | ember-data/src/art.rs:88-89; ember-render/src/images.rs:222 | No download size cap; image decode uses the default 512 MiB limit on a 2 GB Pi |
| 8 | low | ember-input/src/backend.rs:186 | CEC fd POLLERR/POLLHUP is never handled, so the input thread busy-loops if the adapter goes away |
| 9 | low | ember-input/src/cec.rs:124 | Active Source is re-announced on every HDMI reconnect, so the always-on Pi can pull the TV's input |
| 10 | low | ember-data/src/sync.rs:298 | `jf.resolve()` runs before the request loop, so `shutdown()` can block for minutes |
| 11 | low | ember-data/src/sync.rs:210,358 | The daily timer is one long monotonic sleep; it misfires after an NTP clock jump (no RTC) or across DST |
| 12 | low | ember-player/src/player.rs:569 (ember-app) | `restart_deadline()` is unused by the app, so delayed live restarts fire up to 10 s late |
| 13 | low | masks (both crates) | Edge cases: a stream path without a trailing segment, percent-encoded URLs, `x-emby-token:` headers, secrets under 4 chars |
| 14 | low | ember-data/src/clients/trakt.rs:28,92 | `TraktToken` and `DeviceCode` derive `Debug` with the tokens in plain text |

---

## 1. Secrets

### F1: Jellyfin `Token="…"` survives `ember_player::mask_secrets` (medium, verified)

`mask_secrets` (`crates/ember-player/src/mask.rs:52-71`) looks for `token=` and then takes the value up to the first `"`. For the Jellyfin header the value *starts* with `"`, so the match is empty and nothing is masked. The `\"`-escaped form that mpv prints only gets a `***` inserted before the token.

The scratch program loaded a URL with the app's own `Authorization` header (`Jellyfin::auth_header()`, jellyfin.rs:104) and collected `Event::Log`:

```
log_level=v:     [cplayer] v: Set property: http-header-fields=["Authorization: MediaBrowser Client=\"Ember\", Token=***"<TOKEN>\""] -> 1
log_level=trace: [ffmpeg] trace: Authorization: MediaBrowser Client="Ember", Token="<TOKEN>"
```

The real token appeared where `<TOKEN>` is shown. Other results:
- At the shipped level (`warn`, `ember-app/src/playback.rs:69`) nothing leaked. The leak appears as soon as anyone raises `log_level` or `msg-level` to debug playback, and the app prints `Event::Log` to the journal (`shell.rs:1200`).
- `ember_data::mask::mask_url` handles this form correctly (its `token="` rule).
- The player's integration test `live_stream_restarts_on_eof_and_masks_credentials` only checks Xtream path credentials, not the header.

**Fix:**
- In `mask_secrets`, when the value starts with `"` or `\"`, mask up to the matching closing quote.
- Add `x-emby-token`/`authorization` header-name rules.
- Better: give `ember_player::Config` a `secrets: Vec<String>` that is exact-replaced, raw and percent-encoded, in every `Log`/`CommandFailed`/`EndFile.error` text, the same way `ember_data::mask::scrub` does.
- Extend the test: run the Jellyfin-header test at `log_level = "v"` and assert the token is absent.

### F2: Provider host reaches the journal at the production level (medium, verified)

The task treats the Xtream host as a secret. `Config::secrets()` (config.rs:356) agrees, and the sync side scrubs it. The player side does not, because neither masker touches hosts. At `warn` level, a refused connection produced:

```
[ffmpeg] error: tcp: Connection to tcp://127.0.0.1:1 failed: Connection refused
```

That is `tcp://<provider-host>:<port>` in the real app, and `shell.rs:1200` prints it with no further scrubbing. The `/live/<user>/<pass>/` part stayed masked: a scan of all log lines for user/pass came back false.

The same class of leak:
- `ember_data::art::fetch` (art.rs:74, :91) maps reqwest errors with `mask_url(&e.to_string())` and *without* `without_url()`. The error keeps the full URL and host. Provider `stream_icon` URLs often point at the provider host.
- ember-app prints this at `ember-app/src/art.rs` (`eprintln!("ember: art: …")`).
- `ember-render/src/images.rs:139` prints `req.key`, a path or URL, on every decode failure.

**Fix:**
- In the app, route `Event::Log`/`CommandFailed` text and art errors through `cfg.scrub()`, which includes the host, instead of `mask_secrets`/`mask_url`.
- Or add the secrets list to the player config (F1).
- In `art::fetch`, call `e.without_url()` as `clients::net_err` already does.

### F14: Latent `Debug` exposure (low, inspection)

- `TraktToken` (trakt.rs:28) and `DeviceCode` (trakt.rs:92) derive `Debug`, so `access_token`, `refresh_token` and `device_code` print in plain text if anyone ever `{:?}`s them. Nothing does today; I grepped ember-app and ember-ui.
- **Fix:** write a manual `Debug` that prints `<set>`.
- Minor, same file: `save_token` (trakt.rs:150) sets mode 0600 only when it creates the file. A leftover `trakt_token.json.tmp` with wider permissions keeps them.

### F13: Mask edge cases (low, verified)

A scratch run of both maskers gave these results (U/P = user/pass):

| Input | `mask_secrets` (player) | `mask_url` (data) |
|---|---|---|
| `http://h/movie/U/P` (no trailing segment) | not masked | not masked |
| `http%3A%2F%2Fh%2Flive%2FU%2FP%2F1.ts` | not masked | not masked |
| `x-emby-token: T` | not masked | not masked |
| `MediaBrowser Token="T"` | **not masked** (F1) | masked |

Also, `mask::scrub` ignores configured secrets shorter than 4 chars (mask.rs:45). URL positions are still masked by the regex, but a short password elsewhere in free text is not.

**Fix:** treat a trailing `/(live|movie|series)/a/b$` as credentials. Mask percent-encoded `%2F(live|movie|series)%2F` forms.

**Checked and fine:**
- `net_err` drops the URL, and decode errors carry only serde's position text.
- `Config`'s Debug is redacted, and toml errors are rewritten.
- `LoadRequest`'s Debug is masked.
- `Player::Error.what` never carries the URL.
- Art cache file names are FNV hashes of the URL.
- Catalogue tables don't store `direct_source`.
- The Trakt token file is atomic (rename) with mode 0600.
- `SyncStatus.problems` and `warn()` are scrubbed with the host.

## 2. Memory safety in unsafe code (no defects found)

Checked by inspection, with layouts cross-checked as noted:

**libmpv FFI (ember-player)**
- **Layouts and constants:**
  - Event ids, end-file reasons and render-param ids match `client.h`/`render.h`.
  - Struct sizes are asserted in the tests: `mpv_event_end_file` = 32, `drm_params_v2` = 32 with its interior padding, `mpv_node` = 16.
- **Wakeup teardown:** `Core::drop` calls `mpv_set_wakeup_callback(NULL)` before `mpv_terminate_destroy`. libmpv takes `wakeup_lock` both when setting the callback and when invoking it. So no `on_wakeup` is running once the setter returns, and the boxed `Wake` is freed afterwards. Correct.
- **Render teardown order:** `RenderContext` holds `Arc<Core>`, so `mpv_render_context_free` always runs before terminate. The update/proc closures are boxed and freed after the context.
- **DRM render params:** I suspected `MPV_RENDER_PARAM_DRM_DRAW_SURFACE_SIZE` pointed at a stack local (render.rs:135). mpv `talloc_memdup`s every native-resource param in `libmpv_gpu_context_create` (checked in `video/out/gpu/libmpv_gpu.c`), so it is safe. The boxed `DrmState` keeps `atomic_request_ptr` stable.
- **C strings and nodes:** `set_property_async(MPV_FORMAT_STRING, &p)` and `RawNode` both keep their data alive for the duration of the call, and mpv copies it. Event data is copied out (`cstr`, `Node::from_raw`) before the next `mpv_wait_event`. A NULL `p.data` only occurs with `MPV_FORMAT_NONE`, which is handled.
- **Thread safety:** `Player` is `Send` but not `Sync`. `mpv_wait_event` is reachable only through `&mut`.

**ember-input**
- The CEC struct sizes are compile-time asserted (56/92/80), and the ioctl numbers are tested against C values.
- `EVIOCGNAME` and `EVIOCGBIT` are bounded by the buffer length.
- `EVIOCSMASK` with `codes_size = 8` is accepted on 64-bit; the kernel truncates to `BITS_TO_LONGS`.
- `parse_inotify` uses `get()`, so it is bounds-safe.

**ember-sfx and ember-render**
- ember-sfx: the ALSA write loop tracks `frames × CHANNELS` correctly, and `io_i16` checks the format.
- ember-render: evicted textures are deleted and then forgotten by the layers (`forget_textures`). The capture FBO is recreated cleanly. The renderer is created once per process.

## 3. 24/7 correctness

### F3: Art prune vs UI cache: posters disappear until restart (medium, inspection)

1. `ember_data::art::prune` (art.rs:99) runs after every full sync. It deletes every file in `~/.cache/ember/art` that is not on today's Home, Trex browse or Live favourites.
2. The app's `Art::resolve` (ember-app/src/art.rs:85) looks in the sync dir first and caches `State::Ready(path)` for the life of the process.
3. The renderer caches a failed decode as `Entry::Failed` keyed by path, forever (images.rs:140; `get()` never retries).

**Scenario:** a poster appears on Home and is also shown in search, My List or an Info page. The next 05:00 sync rotates Home and prunes the file. Once its texture is LRU-evicted, the redraw calls `image::open` on the deleted path. The renderer marks it Failed, and `Art` still says Ready. The card shows the text fallback until Ember restarts. On an appliance that never restarts, this accumulates daily.

**Fix (any one):**
- the renderer retries `Failed` entries after a while, or exposes `failed(req)` so `Art` can drop its Ready state and re-download;
- `Art::resolve` re-checks `exists()` for Ready paths in the sync dir;
- `prune` only deletes files not used for N days (touch on use).

### F4: Cache tables grow without bound (medium, inspection)

`grep 'DELETE FROM'` shows no purge for these tables:
- `trex_details_cache`: one row per title ever opened or detail-fetched, JSON blobs;
- `mdblist_cache`: one row per id candidate, so up to 3 per title;
- `trakt_cache`: `related:*` and `search:*` keys per title;
- `mdblist_usage`: one row per day.

The TTL only triggers a refetch, and nothing removes old rows. Rows for titles that left the provider catalogue live forever. It grows slowly, but it never stops on an SD-card appliance.

Related, outside scope: ember-app's `ui-art` dir is trimmed to 256 MiB only at start (`ember-app/src/art.rs` header), so it grows freely between restarts.

**Fix:** at the end of a full sync, `DELETE … WHERE fetched < now - 30*86400`. For `trex_details_cache`, also delete rows whose id is no longer in the live generation. For `mdblist_usage`, keep the last 31 days.

### F5: `Sfx::set_muted` can stall the UI thread (low-medium, inspection)

`set_muted` (lib.rs:155-162) waits on `ack_rx.recv()` with no timeout. The sfx thread answers only between ALSA writes. The PCM is opened in *blocking* mode (output.rs:26), and `writei` (output.rs:58) blocks until there is room.

**Scenario:** HDMI audio stops consuming, for example because the sink is gone or the I2S/HDMI clock stops on hot-unplug. `writei` blocks until the kernel's ~10 s DMA timeout returns `-EIO`. Pressing Play calls `set_muted(true)` on the UI thread (ember-app shell.rs:981), and the UI freezes for up to ~10 s.

**Fix:**
- `ack_rx.recv_timeout(Duration::from_millis(300))`;
- open the PCM nonblocking and `poll` its descriptors along with a wake fd, so a Mute command interrupts a write.

### F6: WAL file never shrinks; may grow under read pressure (low-medium, inspection)

`wal_autocheckpoint=0` (store/mod.rs:78) and only `wal_checkpoint(PASSIVE)` (mod.rs:130). There is no `journal_size_limit` and no TRUNCATE/RESTART.

A catalogue swap writes a whole generation, tens of MB. The `-wal` file then stays at that size forever, because SQLite reuses the file but never truncates it without `journal_size_limit`. If the UI connection is mid-read when the sync thread's PASSIVE checkpoint runs, the checkpoint stops at that reader's snapshot. The WAL keeps growing until a later checkpoint finds no readers, and UI writes never checkpoint at all.

**Fix:**
- `PRAGMA journal_size_limit = 16777216` on open;
- at the end of a full sync and the EPG pass, `PRAGMA wal_checkpoint(TRUNCATE)`, falling back to PASSIVE on BUSY;
- check the `(busy, log, checkpointed)` result and log it when `log` stays large.

Related: the busy handler (mod.rs:37) spins for up to ~10 s. On the UI connection, any UI write such as `record_progress` or My List waits behind a sync transaction for that long on the UI thread. Sync's chunked writes keep this short in practice, but keep sync transactions well under 100 ms.

### F7: Unbounded image download and decode memory (low, inspection)

- `art::fetch` buffers the whole body (`resp.bytes()`, art.rs:88-89) with no length cap. Only the 120 s total timeout limits it (clients/mod.rs:72).
- The renderer decodes with `image::open` (images.rs:222ff) using the image crate's default limits: 512 MiB allocation and no dimension cap. It then does `into_rgba8()`, which is another full copy, and runs this on several worker threads at once.

**Scenario:** a broken or hostile provider icon or poster (provider-controlled URLs, any host) is a 12000×12000 JPEG. Each decode takes about 430 MB RGB plus 576 MB RGBA. Two in parallel on the 2 GB Pi trigger the OOM killer against ember.

**Fix:**
- reject `Content-Length` over about 10 MB and stream with a running cap;
- decode with `ImageReader::with_guessed_format()` and `Limits { max_image_width: 8192, max_image_height: 8192, max_alloc: 128 MiB }`.

### F8: CEC adapter error makes the input thread spin (low, inspection)

`backend.rs:186` only acts on `POLLPRI`/`POLLIN` for the CEC fd. When the adapter is unregistered (driver unbind or module reload), `cec_poll` returns `POLLERR|POLLHUP` permanently. The fd stays in the set, `poll` returns immediately, and the loop spins at 100% of a core. The inotify fd has the same pattern. Evdev fds are fine because `read` errors remove them.

**Fix:** on `POLLERR|POLLHUP|POLLNVAL`, drop `self.cec` with a log line and retry opening it on the next hotplug event or a slow timer.

### F9: Active Source on every HDMI reconnect (low, inspection, depends on the TV)

When a STATE_CHANGE makes the adapter ready again, `cec.rs:122-124` schedules `<Active Source>`. That happens on HPD return and on logical-address reclaim. Many TVs toggle HPD when they power on. The Pi runs 24/7, so each time the owner turns the TV on to watch something else, the TV may switch to the Pi's input.

**Fix:**
- announce Active Source only on app start and on explicit user activity (first key after a reconnect);
- otherwise answer `<Request Active Source>` only when the UI is in the foreground.

Confirm the behaviour on the real TV before changing it.

### F10: Sync shutdown can block behind the startup Jellyfin probe (low, inspection)

`run()` calls `rt.block_on(jf.resolve())` (sync.rs:298) before the request loop starts. If the server accepts but never answers, each probe waits for the 120 s request timeout, and `resolve` tries two URLs. A `Shutdown` sent meanwhile is not seen, so `SyncHandle::shutdown()` blocks the caller for up to about 4 minutes. That affects Power → Restart Ember and the app's exit path.

**Fix:** run `resolve` as a `spawn_local` task inside the `select!` loop. Alternatively, use a short per-probe timeout, for example 10 s.

### F11: Daily timer computed once from wall time (low, inspection)

`wait = full_due - now()` becomes a single `tokio::time::sleep` (monotonic) of up to 24 h (sync.rs:358). It is recomputed only when a request arrives.

- **No RTC:** with fake-hwclock the clock starts behind. NTP then steps it, and the armed sleep still fires at the *old* wall time. The 05:00 sync runs at a random hour on the first day. EPG refresh deadlines shift the same way.
- **DST:** `next_daily` (sync.rs:210) uses the UTC offset at *now*, not at the target. A sync armed before a DST change runs an hour off. This doesn't matter for Europe/Istanbul, which has no DST.

**Fix:** cap the sleep at about 10 minutes and recompute. Compute the offset at the candidate target and adjust once.

### F12: Delayed live restarts wait for an unrelated wakeup (low, verified by grep, ember-app integration)

`Player::restart_deadline()` (player.rs:569) exists so the loop can call `drain_events` at the backoff deadline. Nothing in ember-app uses it (`grep restart_deadline crates/ember-app` is empty). After mpv reports a live EOF, the core goes idle and emits no further wakeups. The scheduled reload then runs only when another deadline fires, at worst `REPORT_EVERY` = 10 s later (shell.rs:166).

**Fix:** in `Shell::next_deadline`, `d = d.min(s.player().restart_deadline())`.

### Other checks (no finding)

- **Malformed provider JSON:** every Xtream, Jellyfin and EPG field goes through `Value` accessors with defaults. Byte slicing in text.rs, epg.rs and write.rs happens only at `find()` results or after `get()` succeeded. I found no panic paths.
- **Thread leaks:** the input thread stops via an eventfd and is joined. The sfx thread exits when its channel closes and is joined. Image workers exit when the Images struct drops. `SyncHandle::Drop` sends Shutdown without joining. That is fine, but a panicking worker leaves `Entry::Loading` or `SyncStatus.running` stuck forever, so consider `panic = "abort"` in the release profile for an appliance under systemd restart.
- **Glyph atlas:** reset on overflow, so it is bounded.
- **Image GPU cache:** an LRU bounded by bytes. Its HashMap still keeps `Failed`/`Loading` entries forever, but they are small.

## 4. Hard rule (SPEC §5.6): ember-player supports it

Verified with a scratch program against a local HTTP server that counts accepts and open sockets. Player config: headless, `log_level=warn`, the live per-file options (FFmpeg `reconnect_streamed` etc.).

| Scenario | Result |
|---|---|
| Live TS streaming → `stop()` | idle within 1 s, the provider socket closed (open=0), **0 new connections in the next 8 s** |
| Server drops the stream every 1.5 s, so FFmpeg's internal reconnect loop is running (20 reconnects in 30 s) → `stop()` | **0 new connections** in the 6 s after stop, open=0 |
| `drop(Player)` while connected to a server that never answers | `mpv_terminate_destroy` returned in **100 ms** |

- `stop()` clears `current` and `restart_due`. A late `EndFile` for the old entry can't schedule a reload because `is_live` is false, so there is no reconnect after stop.
- The app goes further and drops the whole `Session`: render context first, then `mpv_terminate_destroy`. That also destroys the AO, which releases `ember_hdmi`.
- I did not verify audio-device release on real hardware.

Two caveats:
- **`RenderContext` keeps the core alive.** If an integrator drops `Player` but keeps the `RenderContext`, mpv keeps playing. `Session`'s field order handles this today; a comment on `Player` would help.
- **`mpv_terminate_destroy` runs on the UI thread.** It was fast in every test, but FFmpeg's `getaddrinfo` can't be cancelled. With DNS unreachable, leaving playback during a stream open could freeze the UI for the resolver timeout (5 s × attempts × nameservers). Not verified.
  - Possible fix: free the render context on the GL thread, then hand `Player` to a reaper thread.
  - Block the *next* `Session::start` until the reaper finishes, so the one-connection rule and the exclusive audio device still hold.

## Not reviewed in depth

I skimmed or partly read these; they need another pass:
- `ember-render/src/renderer.rs` and `layer.rs`: GL state and FBO logic, beyond the resource create/delete paths;
- `ember-data/src/store/read.rs`, `store/write.rs` (generation swap SQL), `catalogue.rs`, `rows.rs` (the slicing at 254-257 was not traced);
- `trakt.rs` `post_auth`/history paths, `mdblist.rs` 95-130 (quota logic);
- `ember-input/src/keymap.rs`, `cec_proto.rs` (protocol replies);
- the ember-sfx WAV parser bounds.

ember-app and ember-ui were read only to see how the crates are called.
