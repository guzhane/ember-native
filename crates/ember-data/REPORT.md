# ember-data: worker report (data layer, SPEC §5–§6)

## Current state (after follow-ups 4–6, worker `epg`): what's left and owner steps

- **Guide (EPG):** nothing is visible yet; integrate has to wire it.
  - Call `store.prepare_epg()` on `Change::Live`.
  - Fill the OSD channel list and the subtitle (`"101 · TRT 1 · 21:00 – 22:00"`) from one `epg_now_next(&ids, now())`.
  - Re-query at `epg::valid_until(..)` with a UI timer.
  - Costs on the Pi: the first query after each guide pass pays the in-memory build (real guide ~6 ms, synthetic 381-channel worst case 41 ms). Queries afterwards are 0.5 ms for all channels and 0.1 ms for 16.
- **Guide coverage:** 72 of 381 curated channels (6 of the 16 favourites). The provider has no TR guide for beIN Sports, Tabii, Tivibu or Spor Smart, so those can only ever show the channel name.
- **Home:**
  - `home()` builds every card on the UI thread: 17.5 ms on the Pi (first call, real data). Integrate may want to call it off the hot path or cache it per `Change::Home`.
  - Kodi's rank tags on the Trending rows need `map::home` (proposal in follow-up 6).
  - SPEC §5.1 still lists "Because you watched": not my file; please drop it there.
- **Databases:** both real `ember.db` files (laptop and Pi) are now at schema v4. They hold the 146/1 Jellyfin library, the guide and the imported My List entry; their junk guide rows from an earlier build were pruned.
- **Leftovers of mine:**
  - Pi: `~/epg/` (binaries, the `MyVideos131.db` copy, a scratch XDG dir with its own `ember.db`);
  - laptop: `target/epg`, `target/epg-aarch64`.
- **Owner, hands-on (when integrate has wired it):**
  1. On the Pi, open Live TV and the OSD channel list on a TRT 1 / S-Sport / TRT Spor / A Spor channel. Check that the programme and times match the real schedule in local time (TRT 1 "Ana Haber" is at 19:00).
  2. On Home, check the order: My List ("A History of Violence"), Continue watching, Trending movies, Trending shows, New movies, New shows. Check that there is no "Because you watched" row and that Jellyfin shows only English-metadata films (146).

## Follow-up 6 (Home rows as in Kodi; Because you watched removed; old My List imported)

- **Order of `Store::home().rows`:** exactly Kodi's `Home.xml`. Empty rows are left out.

  | # | Row id | Title |
  |---|---|---|
  | 1 | `my_list` | My List |
  | 2 | `continue` | Continue watching |
  | 3 | `trex_movie_trend` | Trending movies |
  | 4 | `trex_show_trend` | Trending shows |
  | 5 | `trex_movie_new` | New movies |
  | 6 | `trex_show_new` | New shows |

- **Where the four rows come from:** checked against `../kodi-skin/nightly/ember_nightly.py`. All four are **Trex-only**, which differs from the guess in the request.
  - *Trending* is the Trakt weekly most-watched list. Titles that resolve to Jellyfin go to Spotlight and are left out of this row, as are CAM-only titles. Posters are required, at most 16, in whole rows of 8. Kodi drew a rank tag on these rows.
  - *New* is the provider's newest titles, minus anything already trending. One copy per title, no CAM, same cap.
  - The rules were already ported in `rows.rs` and stored as `home_rows`; only `home()` lacked them. Posters use the TMDb `w185` wall size, and New falls back to the newest titles before the first sync.
- **Trakt without a token:** weekly most-watched needs only the `client_id`, and works today. The laptop run below filled all four rows (16 each) with no Trakt login.
- **Because you watched: removed, not left dormant.**
  - Removed code: `Store::because_row`, `rows::{Seed, because_seeds, because, BECAUSE_*}`, the sync step and its Trakt history/watched fetch, `meta.because_title`, and their tests (rows, store, sync).
  - Migration v4 deletes the stored row and meta.
  - The Trakt client keeps its generic `history`/`watched`/`related` methods.
- **Old data, read-only from `/mnt/le-ro`:**
  - My List: `plugin.video.ember/mylist.json` has 1 entry, "A History of Violence". It is a Kodi library entry (Kodi id 279, IMDb tt0399146 from `MyVideos131.db` `uniqueid`), matched to the Jellyfin "Movies" item. `plugin.video.trekvod/mylist.json` is empty.
  - Trex history: none. `plugin.video.ember/history.json` was never written (no such file anywhere on the card). Kodi's `MyVideos131.db` has only 4 Trex test plays from setup day (19–20 Nov), with no play count or resume point. Its 2 resume bookmarks are Jellyfin items, whose positions the Jellyfin server already keeps.
  - Tool: `examples/import_kodi.rs` plus `ember_data::import::import_my_list`. It keeps the old `added` time, guards itself with `meta.kodi_import`, offers `--dry-run` / `--force`, and opens the Kodi DB read-only.
  - **Imported into the laptop's and the Pi's real `ember.db`:** 1 added, "A History of Violence" `[jf:movie:d57c299a…]`. The Kodi DB was read from a copy in `~/epg/` on the Pi; nothing was written to `/mnt/le-ro`.
- **Laptop `sync_check` on the real `~/.local/share/ember/ember.db`:**
  - result: no problems, 98 s, `jellyfin: 146 movies, 1 shows`;
  - Home: My List 1 (after the import), Continue watching 3, Trending movies 16, Trending shows 16, New movies 16, New shows 16;
  - the stored `because` row is gone (v4).
- **For integrate (proposal):** Kodi showed rank tags on the Trending rows. `map::home` could set `Tag::Rank(i + 1)` for row ids ending in `_trend`, as `map::trex` already does for `trex_trending`.
- **API:**
  - additive: `Store::add_to_my_list(item, added)` and module `import`;
  - removed on request: `Store::because_row`, `rows::because*`, `rows::Seed`. ember-app used none of them; `cargo check -p ember-app` passes.

## Follow-up 4 (Live TV guide / EPG, worker `epg`)

- **Source, measured against the real provider (laptop, 2026-11-29):**

  | | `xmltv.php` (full guide) | `get_short_epg` per guide id |
  |---|---|---|
  | Download | 70 MB, 61 s; 3 792 channels, 216 142 programmes (−24 h…+24 h) | 1.1 MB, 19 s for all 38 ids (`limit=100`, incl. 150 ms pauses) |
  | Useful for the 381 curated channels | the same 38 TR ids + `TRTWorld.tr` (attached to a UK stream) | 38 ids |

  - The old Kodi setup (`pvr.iptvsimple`, `epgPath=/storage/iptv/trek_tr_epg.xml`) used a local file built by `/storage/iptv_trek_live.py`: it streamed `xmltv.php` and kept only the curated channels' ids ("42 channels, 1703 programmes").
  - Only **42 of the 381 curated channels** have an `epg_channel_id` (38 distinct). The provider has **no TR guide for beIN Sports, Tabii, Tivibu or Spor Smart** anywhere (the full XML only has other countries' beIN schedules, e.g. `beINSports1.au`, which we must not use).
  - Decision: `get_short_epg`, one small JSON request per distinct guide id, parsed and stored one channel at a time (no large XML in RAM).
  - A channel without its own id shares the guide of a curated sibling with the same `channel_key` (`TRT 1 4K` → `TRT1.tr` of `TRT 1 HD`), only when that key maps to exactly one id: **74 channels** have a guide (72 after junk filtering, see below).
- **Data quirks (verified with real rows):**
  - Titles and descriptions are base64 UTF-8 (`S29kIEFkxLEgS8SxcmxhbmfEscOn` = "Kod Adı Kırlangıç"); a hand-rolled decoder, raw text kept when it doesn't decode.
  - Times: `start`/`end` strings are UTC (the provider's zone) and `start_timestamp`/`stop_timestamp` are unix seconds; both agree. We store the timestamps; display uses the box's local offset (Pi: Europe/Istanbul, +03:00). Check: TRT 1 "Ana Haber" at 16:00 UTC shows as **19:00**, its real air time.
  - Overlaps: 17 of 38 ids have duplicate or overlapping entries, typically a placeholder ("Dizi", "Program") over the real title. "Now" = real title before placeholder, then shortest, then latest start; "next" = first programme starting at or after now's end.
  - Junk: entries longer than 12 h are dropped (10 of 796 real rows, e.g. a 25 h film on TV 8.5, 90–99 h "Program" fillers). TV 8.5 now shows no guide rather than a wrong one.
- **Storage:** migration v3, table `epg(ch, start, stop, title, descr)` keyed by guide id, index `(ch, start)`. Pruned to `now − 2 h … now + 24 h` and to ids of the stored (curated) channels. An id that fails or answers empty keeps its previous rows.
- **Sync:** the guide pass runs right after each Live TV sync (inside the full sync), on start when the stored guide is older than 3 h, then every 3 h (the shortest forward coverage at the provider was 7.8 h). It runs on the sync thread and never blocks the UI. It gives up after 2 failed requests in a row, retries in 20 min, and is never a sync "problem". It is announced as **`Change::Live`** (no new `Change` variant, because `shell.rs` matches exhaustively). `SyncHandle::refresh_epg()` forces a pass.
- **Query:** `Store::epg_now_next(&[stream_id], at) -> Vec<NowNext>`, in input order, `None`s for channels without a guide. It reads an in-memory guide (rebuilt when `meta.epg_gen` / `meta.live_gen` move), because an indexed SQLite lookup per channel was ~25 µs on the laptop (19–24 ms for 381 channels).
- **Results:**

  | | Laptop | Pi (load avg ~1.2) |
  |---|---|---|
  | now/next, 381 channels all with a guide (synthetic worst case, 10 k programmes), worst of first call + 20 | 0.16–0.26 ms | **2.0–2.3 ms** (asserted < 5 ms) |
  | same, 16 channels | 0.007 ms | 0.26–0.33 ms |
  | in-memory guide build (once per pass), synthetic 10 k rows | 3.8 ms | 41 ms |
  | real guide: build / now/next for all 381 / 16 favourites | 3.5 ms / 0.10 ms / 0.02 ms | 6.4 ms / 0.43 ms / 0.12 ms |
  | real guide pass | 12.7 s | 12.4 s |

- **Real `sync_check --no-art` (laptop and Pi, own XDG dirs, no problems), favourites at 18:2x local:**

  ```
  S-SPORT HD · now: 18:15 – 20:15 Deportivo - Barcelona | next: 20:15 – 20:30 Özetler
  S-SPORT 2 HD · now: 17:00 – 19:00 Sassuolo - Napoli | next: 19:00 – 21:00 Türkiye - İzlanda
  TRT 1 HD · now: 17:30 – 19:00 Kod Adı Kırlangıç | next: 19:00 – 20:00 Ana Haber
  TRT SPOR HD · now: 18:00 – 22:00 Aktüel Futbol | next: 22:00 – 23:30 Stadyum
  A SPOR HD · now: 18:00 – 20:00 Ana Haber | next: 20:00 – 21:00 Avrupa'dan Futbol
  (beIN Sports 1/2/3/5/Haber, Tabii Sport 1–3, Tivibuspor 1, Spor Smart, TV 8.5: no guide)
  ```
- **API (additive only):**
  - `model::Programme { title, start, stop, description }` with `span()` (`"21:00 – 22:00"`, local time) and `progress(at)`; `model::NowNext { stream_id, now, next }`.
  - `Store::epg_now_next`, `epg_schedule(stream_id, from, to)`, `prepare_epg`, `epg_synced`, `epg_keys`, `epg_sources`, `replace_epg`.
  - `epg` module: `local_clock`, `clock(t, offset)`, `valid_until(&[NowNext])`, `parse_listings`, `now_next`, `guide_text`, `sync_guide`, constants.
  - `Xtream::short_epg`, `SyncHandle::refresh_epg`.
  - `replace_live` now also bumps `meta.live_gen`.
- **For integrate (proposals, not done):**
  - `map.rs`: call `store.prepare_epg()` on `Change::Live`. Then fill `osd::Channel.now` with `now.title` and the OSD subtitle with `"{num} · {name} · {now.span()}"` from one `epg_now_next(&ids, now())`.
  - No event fires when a programme ends: re-query at `epg::valid_until(&list)` (a timer on the UI loop).
- **Tests:**
  - unit: base64 (real values, padding, Turkish characters, junk), UTC/offset formatting, overlap rules on real shapes, `valid_until`, the 25 h junk row;
  - `tests/epg.rs`: captured TRT 1 / ATV answers (`tests/fixtures/xtream_short_epg_{trt1,atv}.json`, titles only, no credentials), storage/pruning/siblings, the pass against a mock provider (incl. outage: stops after 2 ids, keeps the guide, masked errors), the sync thread end to end (`Change::Live`, `refresh_epg`), and the ignored benchmark `now_next_bench`.

## Follow-up 5 (Jellyfin library allow-list, owner request)

- The owner's Jellyfin has three libraries (`/UserViews`): **Filmler** (movies, the same films with Turkish metadata), **Movies** and **Shows**. That gave 292 movies with duplicates and Turkish titles/genres.
- `[jellyfin] libraries = ["Movies", "Shows"]` (case-insensitive; empty = all) is now written to both `config.toml` files (laptop and Pi, still 0600). Nothing was changed on the server: only GET requests.
- The sync resolves the names via `/UserViews` and fetches the library, Resume and Next Up per allowed view (`ParentId`). Spotlight and the other rows only see the stored (allowed) items. The full library replace purges the rest. When the allow-list changes (`meta.jellyfin_libraries`), a library sync runs on the next start even if the last full sync is fresh. An allow-list that matches no library is an error and keeps the stored library.
- **Laptop `sync_check` (scratch DB that held the old 292):** `jellyfin: 146 movies, 1 shows`, 146 distinct titles, no problems. The Turkish titles left (Keloğlan, Dünyayı Kurtaran Adam, Kasırga, …) are Turkish films inside "Movies" itself. Two of them have Turkish genre names ("Komedi"; "Dram, Aksiyon, Vahşi Batı") in that library's own metadata.
- **API (additive):** `JellyfinConfig.libraries`, `JellyfinView`, `Jellyfin::views`, `items_in`, `all_episodes_in`, `resume_in`, `next_up_in` (the old methods delegate with no parent). Test: `tests/jellyfin_libraries.rs` checks the purge of a stored Filmler item, that Filmler is never requested, and that every request is a GET.
- **Owner's own databases:** both real `ember.db` files (laptop and Pi) were synced by `sync_check` and now hold 146 movies / 1 show. On the Pi: `jellyfin: 146 movies, 1 shows`, no problems.


## Follow-up 3 (curated Live TV grid, SPEC §5.4)

- **Source, read-only:**
  - the old Kodi IPTV Simple played the local M3U `/storage/iptv/trek_tr.m3u` (`/mnt/le-ro/iptv`, root-only, read with sudo);
  - its build log: "382 channels in 11 groups";
  - display labels came from `/mnt/le-ro/.config/ember/pvr_group_labels.json`;
  - Kodi's group order (`TV46.db` `channelgroups`) equals the M3U order.
- **Finding:** every M3U group is exactly one provider category (`TR| TURKIYE` and so on), in the provider's channel order, with its `#####` separator rows dropped. Stream ids match 382/382, and names are the provider names without the `TR| ` tag.
- **Config:** `[live] groups = [{ category, label }, …]` is written to both `config.toml` files (mode 0600 kept), in order:

  | Provider category | Label |
  |---|---|
  | `TR| TURKIYE` | Türkiye |
  | `TR| AVRUPA & YEREL` | Avrupa & Yerel |
  | `TR| HABER KANALLARI` | Haber |
  | `TR| MUZIK KANALLARI` | Müzik |
  | `TR| COCUK & DINI` | Çocuk & Dini |
  | `TR| BELGESEL KANALLARI` | Belgesel |
  | `TR| SINEMA KANALLARI` | Sinema |
  | `TR| REDBOX` | Redbox |
  | `TR| SPOR KANALLARI` | Spor |
  | `TR| MAC KANALLARI` | Maç |
  | `TR| TABII SPORT` | Tabii Sport |

  `category` may be the provider name (case and whitespace are ignored) or its id. An empty list shows every provider category, as before.
- **Code:**
  - `catalogue::curate_live()` runs in the sync. It keeps only the listed categories, in config order, under their labels, and strips channel names to the old form (`TRT 1 HD`).
  - Every Live TV list now drops separator rows. The new helpers are `text::is_separator()` and `text::strip_country()`.
  - Unmatched entries produce a sync warning. `live.favourites` still resolve: all 16 do, and all have local picons.
- **API changes (additive only):**
  - `config::LiveConfig.groups` (new field) and `config::LiveGroupConfig` (new type);
  - `catalogue::curate_live`, `text::strip_country`, `text::is_separator` (new functions).
  - No store or model signatures changed.
  - **Value change:** with groups configured, `LiveGroup.name` is the label and `Channel.name` loses its country tag.
- **Result:** `sync_check --no-art` on the laptop (70 s) and the Pi (60 s, load average 0.6–1.0) reports no problems and 11 groups:
  - Türkiye 39
  - Avrupa & Yerel 54
  - Haber 47
  - Müzik 21
  - Çocuk & Dini 21
  - Belgesel 29
  - Sinema 66
  - Redbox 10
  - Spor 63
  - Maç 24
  - Tabii Sport 7

  That is 381 channels. The old M3U had 382 because it listed the heading `##### TR DINI KANALLARI #####` inside Çocuk & Dini as a channel; we drop it on purpose. Every other group matches the old one channel for channel.
- **Not mirrored:** the old skin also showed Kodi's automatic "All channels" group ("Tüm kanallar") as a last card. The 11 curated groups are what the task asked for; adding an "all curated channels" card would be a small follow-up.
- **Tests:** 79 tests pass and clippy is clean. New tests: curation and separators (unit), country tags (unit), and the curated grid end to end through the sync (`tests/sync.rs`).

## Follow-up 2 (search ≤ 10 ms, Jellyfin routes, live config) — summary

- **Search** now runs on an in-memory filter index per catalogue generation (`src/store/search.rs`): ids in display
  order, year, best-copy flag, category lists and all normalised titles in one buffer. A query is one linear pass
  (substring scan for 3+ chars, word-prefix for 1–2) plus one SQL statement for the page's 64 rows, with an **exact**
  total (no capping needed). FTS5 tables are dropped (migration v2): they were slower on the Pi and cost the sync four
  extra writes per title. Poster-size rewriting got a regex-free fast path (regex-lite was the biggest cost of a page).
  - Pi, synthetic 23k+6.6k catalogue, **worst of the cold first call and 20 repeats: 5.5–5.9 ms** (three runs, load
    average 0.9–1.4); was 19–21 ms. The benchmark now asserts **≤ 10 ms** and includes the first call per filter.
  - Pi, **real catalogue** (22 991 movies / 6 640 series), first calls: worst **5.9 ms** (`"e"`, 1 399 hits), `"the"`
    6 193 hits 4.8 ms, category/year 1.9–2.5 ms; load average 1.2–1.7.
  - Index build: 182 ms on the Pi (real catalogue), 240 ms (synthetic); once per catalogue sync, done by
    `Store::prepare_search()` — call it at startup and on `Change::Trex` (otherwise the first search pays it).
- **Jellyfin**: the configured `http://<ip>` (port 80) is a different web app (Next.js) that answers 404; the server
  is **Jellyfin 10.11.11 on port 8096**. Fixed both ways: `config.toml` on the laptop and the Pi now has `:8096`, and the
  client's `resolve()` checks `/System/Info/Public` and falls back to port 8096 when the URL has no port (version shown
  in `SyncStatus::jellyfin_version`). Routes: 10.9+ first (`/Items?userId=`, `/UserItems/Resume`,
  `/UserPlayedItems/{id}?userId=`, `/Shows/NextUp?userId=`), legacy `/Users/{id}/…` on 404, remembered per session (also
  across clones); once modern routes have worked a 404 is not retried. Fixture tests cover both families. Read-only
  probes against the real server: all modern and legacy GET routes answer 200. Nothing was marked watched and no
  playback was reported.
- **Live sync on real services** (`sync_check --no-art`, laptop 54 s / Pi 77 s, no problems): Jellyfin 292 movies /
  1 show, Trex 22 991 / 6 640 / 46 categories, Live 835 groups / 16 favourites, 5 Spotlight slides with MDBList
  ratings and file info, Continue Watching 3, Because You Watched (seed "Sharp Corner") 14, all four Trex rows 16.
  Trakt account rows wait for the owner's own device login (token not copied).
- **Host leak fixed**: the earlier change to `Config`'s `Debug` had silently not applied to `xtream.base_url` (rustfmt
  had wrapped the line). Now every URL prints `<set>/<unset>`, and `Config::scrub` also masks the provider URL and
  host. The test checks both hosts.
- **Favourites**: the old setup's 16 favourites (Kodi PVR group "Favourites", read-only from
  `/mnt/le-ro/.kodi/userdata/Database/TV46.db`) are in `[live] favourites` on both machines as exact provider names
  (`TR| BEIN SPORTS 1`, … in the old row order). Matching is now exact name → name without country prefix → loose key,
  because the key alone picked `UK| BEIN SPORTS 1 HD` and 4K twins. All 16 match on the real list. The 16 picons
  (`/mnt/le-ro/picons/ember`) were copied, renamed to their channel keys, to `~/.local/share/ember/picons` on the Pi and
  the laptop (`picon_dir` set). Nothing was written to `/mnt/le-ro`, and the Trakt token was not copied.
- **Observations**:
  - the old Kodi Live TV showed **11 curated groups** (an M3U), while the Xtream API lists 835; matching the old groups
    needs either that M3U or a group allow-list (the labels are in `/mnt/le-ro/.config/ember/pvr_group_labels.json`);
  - Spotlight shows some Jellyfin titles and genres in Turkish (the library's metadata language), next to English ones
    elsewhere;
  - Pi scratch files of mine: `~/data/{store_bench,sync_check}`, `~/data/xdg` (a separate `ember.db`, so I didn't touch
    anyone else's), `~/data/cache`.

## What was built (all under `crates/ember-data/`)

| File | What |
|---|---|
| `src/lib.rs` | Crate docs: architecture, typical use, full public API list |
| `src/config.rs` | `Config::load()` (`$EMBER_CONFIG` → `$XDG_CONFIG_HOME/ember/config.toml` → `/etc/ember/config.toml`; none = all sources off). Refuses group/other read/write bits; exec bits only warn. `EMBER_*` env overrides for every secret. `Debug` prints `<set>/<unset>` (hosts included). Parse errors never echo values. |
| `src/mask.rs` | `mask_url()` (`/live|movie|series/<u>/<p>/`, `apikey/password/username/token…=`, `Bearer`, `Token="…"`), `scrub()` (also raw and percent-encoded secret values) |
| `src/model.rs` | Plain owned UI structs: `ItemRef`, `Card`, `Row`, `Spot`, `Home`, `Details`, `Episode`, `TrexQuery`/`Page`, `Category`, `LiveGroup`, `Channel`, `PlayTarget`, … (shaped like `ember-app/src/sample.rs`) |
| `src/store/{mod,schema,read,user,write}.rs` | rusqlite (bundled, FTS5), WAL, `user_version` migrations; all SPEC §6 tables |
| `src/catalogue.rs` | Xtream listings → catalogue rows (language prefix, title/year cleanup, CAM/4K pref), the nightly job's sanity check, live groups |
| `src/clients/{mod,xtream,jellyfin,trakt,mdblist}.rs` | Async clients (tokio + reqwest 0.12 rustls/ring + serde). Every error is masked. |
| `src/rows.rs` | Spotlight, Trex Trending/New (ported from `ember_nightly.py`; Because You Watched removed in follow-up 6) |
| `src/sync.rs` | `SyncHandle`: own thread + current-thread runtime + own DB connection |
| `src/art.rs` | `~/.cache/ember/art/`: hash-named files, extension from content type (the renderer picks its decoder by extension), atomic writes, pruning |
| `src/text.rs` | `norm`/`match_key`/`title_of`/`year_of`/`cat_name`/`is_cam` (ported verbatim), TMDb resize (`w185` walls) incl. the provider mirror rewrite, file-info lines, `channel_key`, ISO-8601 parsing |
| `examples/trakt_login.rs` | Trakt device login on this machine |
| `examples/sync_check.rs` | One full sync against the real config; prints counts and titles (no secrets) |
| `tests/` | `store.rs`, `rows.rs`, `clients.rs`, `sync.rs`, `store_bench.rs` (ignored benchmark), `common/` (synthetic catalogue), `fixtures/` (21 JSON files) |

## Public API (summary; full list in `src/lib.rs`)

- **Store reads** (local only): `home()`, `spotlight()`, `continue_watching()`, `my_list()`, `jellyfin_wall(kind, sort)`, `trex_browse(kind)`, `trex_categories(kind)`, `trex_years(kind)`, `trex_search(&TrexQuery) -> Page<Card>` (offset/limit plus total), `live_favourites()`, `live_groups()`, `live_channels(group)`, `details(&ItemRef)` (with a `stale` flag), `seasons()`, `episodes(show, season)`, `play_target()`, `in_my_list()`, `last_sync()`.
- **Store UI writes**: `record_progress(item, pos, total)` (Trex), `mark_watched(item, bool)`, `toggle_my_list(item)`.
- **Sync**: `SyncHandle::start(cfg, on_change)` / `start_with(cfg, SyncOptions, on_change)`, `refresh_all()`, `refresh_continue()`, `fetch_details(item)`, `mark_watched(item, bool)` (Jellyfin), `playback(event, PlaybackReport)` (Jellyfin start/progress/stopped; `Stopped` also refreshes Continue Watching), `status()`, `shutdown()`. Notifications: `Change::{Home, Jellyfin, Trex, Live, Details(item), Status}`. The callback runs on the sync thread; forward it with an `EventLoopProxy`.
- **Clients**:
  - `Xtream`: categories, VOD/series/live listings, `vod_info_cached`/`series_info_cached` (7-day cache), `stream_url` (contains credentials: player only).
  - `Jellyfin`: `items`, `all_episodes`, `seasons`, `episodes`, `next_up`, `resume`, `set_played`, `report_start/progress/stopped`, `stream_url` + `auth_header`.
  - `Trakt`: `weekly`, `trending`, `related`, `by_tmdb`, `logo`, `history`, `watched`, `device_code`/`poll_device_token`, `ensure_fresh`.
  - `Mdblist`: `fetch`, `lookup` (7-day cache, 404s cached, 900/day budget).

## Rules ported from ../kodi-skin

- Title normalisation and matching keys.
- Category language prefix; CAM/4K pref.
- Catalogue sanity check (no empty or >40 % shrunk catalogue).
- One copy per title in unfiltered searches.
- Trex history:
  - records from 30 s on, finished at ≥ 92 %;
  - only the latest episode per show is kept;
  - Mark watched/unwatched behave as in `history.py`.
- Jellyfin next episode (`_pick_next`).
- Spotlight: 5 slides. Trakt weekly most-watched is matched Jellyfin-first (unwatched only), else the best non-CAM Trex copy. It alternates with fresh Jellyfin additions, both pools rotated daily, and needs a backdrop.
- Trex Trending/New: New skips titles already in Trending; whole rows of 8, at most 16.
- (Because You Watched was ported here and removed in follow-up 6, as in the Kodi setup.)
- A row that comes out short keeps the previous full row.
- MDBList budget; TMDb `w185` wall posters.

## Deviations from the reference (deliberate)

- **Search text:** 3+ characters match a substring (same as the old `LIKE '%q%'`). **1–2 characters match the start of a title word**; a substring match on one letter hits 83 % of titles. Since follow-up 2 this runs on an in-memory index, not FTS5 (see the summary above).
- **Trex episodes:** in the episode list, episodes before the latest history entry count as watched. History keeps only one episode per show.
- **Art:** no separate pre-scaling step. Downloads use TMDb/Jellyfin size variants and the renderer resizes on load.
- **Catalogue storage:** double-buffered (generation `a`/`b`, flipped via `meta.trex_gen`) and filled in 250-title transactions, instead of one transaction or the old temp-file rename.
- **Live TV:** uses Xtream `get_live_categories`/`get_live_streams` (the reference used Kodi PVR and a curated M3U). Favourites come from config `live.favourites` (exact provider names, then fallbacks); picons come from `live.picon_dir/<channel_key>.png`.
- **Config:** added `trakt.api_url` and `mdblist.api_url` (base overrides, for tests and proxies), plus `[live]` and `[paths]` sections.

## Verification

All commands use `CARGO_TARGET_DIR=target/data`.

- `cargo test -p ember-data` passes **76 tests** plus 1 ignored benchmark (after follow-up 2):
  - unit: 36;
  - `clients`: 18 (incl. Jellyfin modern routes, legacy fallback + memory, server check);
  - `rows`: 4;
  - `store`: 14 (incl. favourite matching on real-provider-shaped names);
  - `sync`: 3 (asserts the Jellyfin version);
  - doc: 1.
- `cargo clippy -p ember-data --all-targets --examples` is clean.
- `cargo fmt -p ember-data` has been run.
- **The fixtures are hand-authored**, shaped after the real APIs, not recorded: no credentials exist. The mock server is `wiremock` (dev-dependency).
- The sync tests run the whole engine against one wiremock server playing Xtream, Jellyfin and Trakt, check every screen's data, and check that a failed sync is not stamped and gets retried.

### Benchmark

Command: `cargo test --release -p ember-data --test store_bench -- --ignored --nocapture`. It uses 23 000 movies and 6 600 series over 110 categories, with about 15 % duplicate copies. Since follow-up 2 each figure is the worst of the cold first call and 20 repeats.

| | Laptop | Orange Pi 3 LTS (SD card) |
|---|---|---|
| Search/filter, worst case (asserted ≤ 10 ms; SPEC 20) | 0.8 ms | **5.5–5.9 ms** (was 19–21) |
| Typical search/filter | 0.2–0.7 ms | 1–4 ms |
| Search index build (once per sync) | 19–44 ms | 240 ms (real catalogue: 182 ms) |
| Info lookup, worst (target ≤ 30 ms) | 0.03 ms | **0.3–1.0 ms** |
| First catalogue load | ~1 s | ~10 s |
| Catalogue re-sync | ~1.6 s | ~9.5 s |
| Worst UI write wait during a re-sync | 45 ms | **0.20–0.28 s** (was ~6 s) |

- Before follow-up 2 the worst Pi case (text + category + year, 1–2 characters) sat at the 20 ms line and flaked. Follow-up 2 Pi runs: load average 0.9–1.8, `ondemand` governor.
- The worst UI write wait came down from about 6 s with a one-shot replace and auto-checkpoint.
- Pi run location: `~/data/store_bench` (my file only). It was built in the other worker's `ember-xbuild-rust:trixie-1.100.0` image, which I reused without editing their script; target dir `target/data-aarch64`.

## What's left

- **Live verification:** done for Jellyfin, Xtream and MDBList (follow-up 2). Still open: the Trakt account (owner's
  device login), `?extended=images` logos, and the write paths (mark watched, playback reports), which were deliberately
  not exercised against the real server.
- **Cast:** Cast & Crew for Trex comes from provider `cast`/`director` strings. There is no TMDb people lookup (the reference's `people.py`) and no images.
- **Not done:** on-disk picons in the repo (none exist). The EPG was done in follow-up 4.

## Outside my crate (please note)

- The root `Cargo.lock` gained my dependencies:
  - rusqlite 0.37 (bundled);
  - reqwest 0.12 (rustls-tls / ring);
  - tokio, serde, serde_json, toml 0.8, regex-lite, unicode-normalization, libc;
  - dev: wiremock 0.6, tempfile.
- No other files outside `crates/ember-data/` were edited.
- For integration, ember-app should:
  - keep one `Store` on the UI thread;
  - start `SyncHandle` with an `EventLoopProxy` callback;
  - pass `Jellyfin::auth_header()` to mpv as `http-header-fields`.
- The renderer must load `http(s)` image URLs: card and wall images are URLs unless cached in the art dir.

## Hands-on steps for the owner

On the dev Pi, as user `ember`:

1. (Done by the coordinator and follow-up 2 on the laptop and the dev Pi.) Create `~/.config/ember/config.toml` with mode 0600 (`chmod 600`). Use the sections from `src/config.rs` docs: `[jellyfin] url/token/user_id`, `[xtream] base_url/username/password` plus optional `lang_prefix`/`cam_categories`, `[mdblist] api_key`, `[trakt] client_id`, `[live] favourites = [...]`.
2. Run `cargo run --release -p ember-data --example trakt_login` **on the Pi itself** (or a cross-built binary) and enter the code at trakt.tv/activate.
   - Do not copy the LibreELEC/Kodi token file: Trakt rotates refresh tokens, so one of the two copies would stop working.
3. Run `cargo run --release -p ember-data --example sync_check`. It needs no projector. It prints:
   - catalogue, live and Jellyfin counts;
   - Spotlight titles with ratings and file info;
   - the Home rows (My List, Continue watching, Trending/New movies and shows) with counts and the `home()` time;
   - the Live TV guide: now/next for the 16 favourites (`--epg-only` runs just a guide pass);
   - one search timing.

   Send the output to the coordinator; it holds titles only.
4. Visual checks wait for ember-app integration (Spotlight art, Continue Watching progress, Info page).
