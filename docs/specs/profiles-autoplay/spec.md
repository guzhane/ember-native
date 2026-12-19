# Profiles + autoplay next episode — spec

Owner decisions (2026-12-19):
- Autoplay: **Up-next card + 10 s countdown** near the end of an episode, Play now / Cancel,
  per-profile on/off toggle (default on).
- Accounts: **profiles with optional 4-digit PIN** (household lock, not security). Picker at
  startup, managed in Settings.
- Watch state: **all local in Ember, per profile**, for Jellyfin *and* Trex. Jellyfin's own
  played/resume state is no longer read for the UI. Trakt stays a single shared account
  (it never wrote watch state anyway).
- Clients: **all three** — Pi native UI (`ember-ui` + `ember-app`), webOS and Android TV
  (`webos/` via `ember-web`).

## Non-goals

- No passwords, sessions, tokens or API auth. `ember-web` stays an unauthenticated LAN API;
  the PIN only gates the picker UI.
- No per-profile Jellyfin users or Trakt accounts; no Trakt scrobbling.
- No "Still watching?" cap, no intro/credits detection (fixed lead time, below).
- No avatar images (initial + colour only).
- Live TV favourites stay global (config-driven).

## Glossary / ids

- `ProfileId(i64)` — newtype in `ember-data` (`model.rs`), `ProfileId::DEFAULT = ProfileId(1)`.
- Profile 1 always exists after migration (named `Home`, colour 0, no PIN). It can be renamed
  but **not deleted**. It is the "owner" profile (see Jellyfin server writes).

## 1. Data layer (`crates/ember-data`)

### Migration v5 (append to `schema::migrations()`; never edit v1–v4)

SQL only (runs inside the existing per-migration transaction):

```sql
CREATE TABLE profiles(
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  color INTEGER NOT NULL DEFAULT 0,        -- index into the 8-colour avatar palette
  pin TEXT NOT NULL DEFAULT '',            -- '' = no PIN, else "<salt hex>$<sha256 hex>"
  autoplay INTEGER NOT NULL DEFAULT 1,
  created INTEGER NOT NULL DEFAULT 0,
  sort INTEGER NOT NULL DEFAULT 0);
INSERT INTO profiles(id, name, color, created, sort) VALUES(1, 'Home', 0, strftime('%s','now'), 0);

CREATE TABLE watch_history_v5(
  profile INTEGER NOT NULL, source TEXT NOT NULL,          -- 'jf' | 'trex' (Source::as_str)
  kind TEXT NOT NULL, id TEXT NOT NULL, series_id TEXT NOT NULL DEFAULT '',
  season INTEGER NOT NULL DEFAULT 0, episode INTEGER NOT NULL DEFAULT 0,
  pos INTEGER NOT NULL DEFAULT 0, total INTEGER NOT NULL DEFAULT 0,
  finished INTEGER NOT NULL DEFAULT 0, updated INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(profile, source, kind, id));
INSERT INTO watch_history_v5 SELECT 1, 'trex', kind, id, series_id, season, episode, pos, total, finished, updated FROM watch_history;
-- Seed profile 1 from the Jellyfin mirror so nothing is lost on upgrade:
--   movies: played or position >= 30 s
--   episodes: EVERY played or in-progress Jellyfin episode (per-episode rows, see history model)
DROP TABLE watch_history;
ALTER TABLE watch_history_v5 RENAME TO watch_history;
CREATE INDEX wh_profile_updated ON watch_history(profile, updated);
CREATE INDEX wh_profile_series ON watch_history(profile, source, series_id);

-- my_list gets a profile column (rebuild, copy existing rows to profile 1)
PRIMARY KEY(profile, source, kind, id)
```

(Use the real `Source` string values from `model.rs`; verify against existing `my_list.source`
rows. Also add, in `Store::migrate`, a guard that returns a clear error when the database's
`user_version` is **higher** than the number of known migrations — two binaries share the DB.)

A migration test opens a v4 database containing Trex history, Jellyfin played/in-progress rows
and My List rows, migrates, and asserts the profile-1 contents.

### Store API changes

Every user-state read/write takes a `ProfileId` as its first argument after `&self`:
`record_progress`, `mark_watched`, `add_to_my_list`, `toggle_my_list`, `my_list`,
`continue_watching`, `home`, `card`, `details`, `episodes`, `play_target`, `in_my_list`
(and the private helpers they use: `all_history`, `show_history`, …). Catalogue-only reads do
not change.

**History model per source:**
- Movies (both sources): one row per movie; `finished` when `pos/total >= DONE (0.92)`;
  positions < 30 s are not recorded.
- **Trex episodes: unchanged** — only the latest episode per show is stored; earlier episodes
  are derived as watched (`read.rs` ~1440-1461).
- **Jellyfin episodes: one row per episode** (no sibling delete), preserving today's per-episode
  played flags. Episode watched = its row's `finished`; resume = its `pos` when not finished.
  Season/episode/series come from `jellyfin_episodes` (add a `jf_episode_pos` helper mirroring
  `trex_episode_pos`).
- `record_progress` accepts Jellyfin items (remove the Trex-only early return).
- New `mark_finished(profile, item)` (or equivalent) used by autoplay to mark the current
  episode finished regardless of the 0.92 threshold.
- `mark_watched` for Jellyfin is local: movie → set/clear finished; episode → set/clear its row;
  show watched → finished rows for every known episode (season > 0); show unwatched → delete all
  that series' rows. It no longer edits `jellyfin_items` / `jellyfin_episodes` /
  `jellyfin_continue`.
- Continue watching for a Jellyfin show: its most recently updated episode row; if finished,
  the next episode in order that is not finished (none → show omitted); else that episode with
  progress.
- All Jellyfin reads (`card`, `details`, `episodes`, `play_target`, `continue_watching`) take
  watched / progress / resume from `watch_history` for that profile, **not** from
  `jellyfin_*.played/position_secs` or `jellyfin_continue`. `continue_watching` becomes a single
  history-driven list for both sources (finished episode → next episode, as Trex does).
  `jellyfin_continue` stays in the schema (sync still fills it) but is unused by reads.

### Profiles API (new `store/profiles.rs`)

```rust
pub struct Profile { pub id: ProfileId, pub name: String, pub color: u8, pub has_pin: bool, pub autoplay: bool }
fn profiles(&self) -> Result<Vec<Profile>>                 // ORDER BY sort, id
fn profile(&self, id: ProfileId) -> Result<Option<Profile>>
fn create_profile(&mut self, name: &str, color: u8) -> Result<Profile>   // name trimmed, 1..=24 chars, else Error
fn rename_profile(&mut self, id, name: &str) -> Result<()>
fn set_profile_color(&mut self, id, color: u8) -> Result<()>              // color % 8
fn set_profile_autoplay(&mut self, id, on: bool) -> Result<()>
fn set_profile_pin(&mut self, id, pin: Option<&str>) -> Result<()>       // Some: exactly 4 ASCII digits else Error; None clears
fn check_profile_pin(&self, id, pin: &str) -> Result<bool>               // true when profile has no PIN
fn delete_profile(&mut self, id) -> Result<()>                            // Error for ProfileId(1); deletes its watch_history + my_list rows in one tx
```

PIN storage: 16 random bytes of salt (`getrandom`), `sha256(salt || pin)` (`sha2` crate), stored
as `"<salt hex>$<hash hex>"`; constant-time-ish compare is not required. Add `sha2` and
`getrandom` to `ember-data/Cargo.toml` (latest stable).

### Next episode

```rust
pub struct NextEpisode { pub item: ItemRef, pub show_title: String, pub season: i32, pub episode: i32, pub title: String, pub thumb: Option<ArtRef /* whatever card/episode thumbs already use */> }
fn next_episode(&self, episode: &ItemRef) -> Result<Option<NextEpisode>>
```
Not profile-dependent. Input must be a `Kind::Episode` (else `None`). Jellyfin: next row in
`jellyfin_episodes` by `(season, episode)` with `season > 0` for the same `series_id`. Trex:
existing `trex_next_episode`. Season rollover included.

## 2. `ember-web` API (`crates/ember-web`)

### Profile selection
- Clients send query parameter **`profile=<id>`** on every `/api/*` request (a query param,
  not a header: a custom header would force a CORS preflight on every GET and an older Pi
  server would reject it).
- **Missing** → `ProfileId::DEFAULT` (old clients keep working). **Unparsable or unknown**
  explicit id → `404 {"error":"unknown_profile"}` so the client reopens the picker instead of
  silently writing into another profile.
- Make sure existing `Query<…>` structs tolerate the extra `profile` field (serde must not
  `deny_unknown_fields`). CORS: add `DELETE` to `Access-Control-Allow-Methods`.
- Implement as an axum extractor `ActiveProfile(ProfileId)` used by every handler that touches
  user state (home, info, episodes, play, progress, watched, mylist, jellyfin/trex rows if they
  show watched/progress).

### Profile endpoints (JSON)
| Method & path | Body | Response |
|---|---|---|
| `GET /api/profiles` | — | `[{id, name, color, has_pin, autoplay}]` |
| `POST /api/profiles` | `{name, color}` | `201` profile |
| `POST /api/profiles/{id}` | `{name?, color?, autoplay?}` | `200` profile |
| `POST /api/profiles/{id}/pin` | `{current?: "1234", pin: "1234" \| ""}` | `204`; `403 {"error":"wrong_pin"}` if the profile has a PIN and `current` doesn't match; `400` bad format |
| `POST /api/profiles/{id}/unlock` | `{pin}` | `204` / `403 {"error":"wrong_pin"}` |
| `DELETE /api/profiles/{id}` | — | `204`; `409 {"error":"cannot_delete_default"}` for id 1 |
| unknown id anywhere | | `404 {"error":"not_found"}` |

Errors use the existing `json_err` shape.

### Playback
`PlayDto` gains:
- `autoplay: bool` (active profile's setting; false for live and movies),
- `next: Option<NextDto>` where `NextDto { item: ItemRefDto, title: String /* episode title */, label: String /* "S2 · E5" */, show_title: String, thumb: Option<String> /* art URL like other DTOs */ }`
  — only for episodes; `None` at the end of a show.

`/api/progress`: writes local history for **both** sources (via `record_progress` with the
active profile) and keeps the existing Jellyfin session reports (`report_start/progress/stopped`)
unchanged — those keep Jellyfin's transcode sessions alive.

`/api/watched`: local `mark_watched` for the active profile; the remote Jellyfin `set_played`
call is made **only when the active profile is `ProfileId(1)`**.

`--sample` mode: `SampleState` supports profiles (in memory, starts with `Home`), per-profile
my list / progress, and `next` for sample episodes, so the web UI is testable on a desktop.

## 3. Up-next behaviour (both UIs, identical)

- Applies when: the item is an episode, `next` exists, profile `autoplay` is on, duration is
  known and ≥ 120 s.
- **Card appears** when `remaining <= 30 s` (`UP_NEXT_LEAD_SECS = 30`). Countdown starts at
  10 s (`UP_NEXT_COUNTDOWN_SECS = 10`) and ticks once per second.
- Card (bottom-right, above the OSD bar area, 1920×1080 canvas): episode thumb (16:9, 320×180),
  "Up next" label, `"<label> · <episode title>"`, countdown text "Playing in 7", two buttons
  **Play now** (default focus) and **Cancel**.
- While the card is visible it owns keys: Left/Right move focus, OK activates, Back = Cancel.
  PlayPause/seek keys still go to the player (seeking back beyond the lead window hides the
  card and resets it so it can appear again).
- Countdown reaches 0, **Play now**, or a **real EOF while the card is visible and not
  cancelled** → run the normal stop path (records progress), THEN `mark_finished` the current
  episode (it must be the last write — `record_progress` recomputes `finished` from the
  position), then start the next episode (resume if the profile has a position for it).
  An `Error` end, or an EOF when the card was never shown (e.g. a dropped stream reporting EOF
  early), **never** advances — it behaves exactly as today.
- **Cancel** → card hidden for the rest of this episode; EOF behaves as today (stop, back to
  previous screen).
- If the OSD is visible when the card appears, the OSD hides; the card is independent of OSD
  auto-hide.

## 4. Profile picker & management (both UIs)

- **Startup gate:** if there is more than one profile, or the only profile has a PIN, show the
  full-screen picker before Home. Otherwise auto-select the only profile.
- Picker: "Who's watching?" title, row of avatar tiles (circle 160 px, colour from palette,
  uppercase initial, name under it), focused tile scaled like cards. OK on a PIN profile opens
  the **PIN pad**: 4 masked dots, 3×4 digit grid (1-9, Delete, 0, OK); wrong PIN shakes / shows
  "Wrong PIN" and clears.
- Avatar palette (8): `#F5B83D #E5484D #3E9BF5 #46A758 #8E4EC6 #F76B15 #12A594 #D6409F`.
- Active profile is remembered: Pi → `meta.active_profile`; web → `localStorage['ember_profile_id']`.
  On web, if the remembered profile has a PIN, the picker is shown at launch anyway.
- **Settings → Profile** (new root row showing the active profile name) opens a submenu:
  `Switch profile` (opens picker), `Rename` (keyboard), `Colour` (cycle with Left/Right),
  `Autoplay next episode: On/Off`, `Set PIN` / `Change PIN` / `Remove PIN` (PIN pad; changing
  or removing requires the current PIN), `Add profile` (keyboard for name → new profile with next
  palette colour), `Delete profile` (confirm; hidden for profile 1; deleting the active profile
  switches to profile 1).
- Switching profile reloads Home and drops cached rows.

## 5. Pi native (`ember-ui`, `ember-app`)

- `ember-ui`: new `profiles.rs` (picker screen), `pinpad.rs` (PIN pad screen), Up-next card in
  `osd/` (new `upnext.rs` drawn by `Osd::draw`), settings Profile submenu. New `Route`s /
  `Command`s, e.g. `Route::Profiles{gate: bool}`, `Route::PinPad{..}`,
  `Command::SelectProfile(i64)`, `Command::CreateProfile{name}`, `Command::RenameProfile{..}`,
  `Command::SetProfileColor{..}`, `Command::SetAutoplay(bool)`, `Command::SetPin{..}`,
  `Command::DeleteProfile(i64)`, `Command::PlayNext`, `Command::CancelUpNext`.
  `PlaybackState` gains `up_next: Option<UpNextModel { title, label, thumb, countdown: Option<u8> }>`.
  Keyboard: name entry uses the existing keyboard (its lowercase grid is acceptable; capitalise
  the first letter when saving).
- `ember-app` (`shell.rs`): holds `active_profile: ProfileId`; passes it to every Store call;
  startup gate; handles the new commands; computes `next_episode` at `play()` time; drives the
  Up-next timing from position/duration with a 1 s deadline in `next_deadline()`; on EOF/PlayNext
  calls `stop_playback` (records progress) then `play(next)`. Jellyfin `set_played` remote sync
  (`sync.mark_watched`) only for profile 1.

## 6. Web client (`webos/`)

- `apiRequest` appends `profile=<id>` (correct `?`/`&` joining) when a profile is selected;
  a `404 unknown_profile` response clears the remembered profile and opens the picker.
- New layers `'profiles'` and `'pinpad'` following the existing layer pattern
  (`returnLayer`, `updateFocus` branch, keydown dispatcher branch, Back handling).
- Settings root gains `Profile` row (fix the hard-coded `s.idx < 4` bound to use the rows
  length).
- Up-next card in `#player-root` with CSS in `app.css`; timing from `timeupdate`; works with the
  Android NativeVideo shim unchanged.
- ES5 only. Android shim and webOS behaviour otherwise unchanged.

## Verification

- `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`
  (if clippy currently passes on `main`; otherwise no *new* warnings).
- `ember-data` unit tests: migration v4→v5 with seeded data; per-profile isolation (two
  profiles, progress/my list don't leak); Jellyfin movie/episode history + derived watched;
  `next_episode` for both sources incl. season rollover and last episode; PIN set/check/clear;
  delete profile cascade; cannot delete profile 1.
- `ember-web` tests for the `profile` query param (missing → default; invalid/unknown → 404), profile
  endpoints, PIN 403, `PlayDto.next/autoplay`.
- Web: headless Chromium against `ember-web --sample` driving keys: picker → PIN → Home; play a
  sample episode, fake near-end time, card appears, countdown advances, Cancel hides it.
- Pi: `cargo run -p ember-app -- --sample` with scripted `--keys` + screenshots if the app
  supports it (check `ember-app` CLI), else unit tests on the OSD/Up-next state machine in
  `ember-ui`.
- Hands-on on the projector/TV: owner checklist in final report.

### Baselines (measured 2026-12-19 before any change)
- `cargo test --workspace`: all pass except two pre-existing failures in
  `crates/ember-player/tests/playback.rs` (`pi_audio_modes_toggle_the_ac3_encoder_at_runtime`,
  `provider_host_is_scrubbed_from_error_logs`; environment-dependent mpv tests). These must not
  be "fixed" or touched; no *new* failures allowed.
- `cargo clippy --workspace --all-targets -- -D warnings` currently fails on a pre-existing
  `ember-sfx` lint (`chunks_exact_mut`). Gate instead on
  `cargo clippy -p <crate you touched> --all-targets -- -D warnings` showing no lints in files
  you changed.
- Pi UI screenshots on desktop: `cargo run -p ember-app -- --sample --keys <k1,k2,…> --shot <png>`
  (see `crates/ember-app/src/main.rs` for flags).
