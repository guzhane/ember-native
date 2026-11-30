# ui-live report: Live TV, Settings, Keyboard (ember-ui)

## Files
- crates/ember-ui/src/live.rs: `LiveTv` (gallery `live`) and `LiveGroup` (gallery `live-group`)
- crates/ember-ui/src/settings.rs: `Settings` modal (gallery `settings`)
- crates/ember-ui/src/keyboard.rs: `Keyboard` modal (gallery `keyboard`)
No shared files were edited.

## View models and API the app fills
- live: `Channel { id (Xtream stream id), num, name, picon (path/URL; empty = name drawn in tile), live (red e_live dot) }`,
  `Category { id, name, count, logos: Vec<String> (max 2, right to left) }`,
  `LiveModel { favourites, categories }`, `GroupModel { name, channels }`.
  `LiveTv::new(model, now)` / `set_model`; `LiveGroup::new(model, now)` / `set_model`; `focus()` accessors.
  Field names follow ember_data::model::{Channel, LiveGroup}. ember-data's `picon: Option<String>` maps to
  `picon.unwrap_or(icon)`.
- settings: `SettingsModel { audio: AudioOutput, info: SystemInfo { ip, cpu_temp, disk, last_sync } }`
  (strings come pre-formatted; empty shows a dash). `Settings::new(model, now)`, `set_audio`, `set_info`.
- keyboard: `Keyboard::new(title, text, live: bool)`, `text()`. Max 64 chars.

## Outcomes
- LiveTv: OK on a favourite -> `Play(PlayRequest{ item: ItemRef{Live, Channel, id}, resume: None })`;
  OK on a category -> `Open(Route::LiveGroup(name))`; Up from the favourites row (or from the first category row
  when there are no favourites) -> `Ignored` (top menu); Back -> `Ignored` (shell leaves the page); arrows at
  other edges -> `Consumed`. page() = Live.
- LiveGroup: OK -> `Play(..)`; Back -> `Back`; Up from the first row -> `Ignored`. page() = Live.
- Settings (transparent): `Command::RefreshLibrary | Reboot | PowerOff | RestartEmber` (final: the app should pop
  the modal after them); `Command::SetAudioOutput(x)` (the modal stays open, check mark already moved);
  Back/Menu closes a sub-level first (`Changed`, focus restored to the parent row), then `Back`. Everything else is
  `Consumed`, so keys never reach the page below.
- Keyboard (transparent): live=false: typing -> `Changed`, Search key -> `Command::Search(trimmed text)` (app pops).
  live=true: every edit (letter, space, delete, clear) -> `Command::Search(text)` (app must NOT pop); the action key
  reads "Done" and returns `Back`. Back -> `Back` in both modes. Home -> `Ignored`; other keys `Consumed`.

## Screenshots checked (scratchpad)
live0 (fav 0 focused), live1 (Haber category focused), live2 (fav 9 with row scrolled, picon-less fallback),
grp0/grp1 (channel grid, scrolled to the short last row), set0/set1/set2/set3 (root, audio, info, power),
kb0/kb1 (letter focus, action key focus).

## Deviations
- Geometry comes from skin.ember (Categories title y=470, cards at 96+439*i / 526+224*row), not the mockup (480): the skin is the later refinement.
- Channel caption is the channel name (task + no EPG in ember-data), so the mockup's "<show> · now" line and progress
  bar are gone. In the mockup every tile has a live dot; that's the `live` flag (all true in the sample).
- Focus ring is amber (SPEC), not the mockup CSS's white ring.
- Category card tones (12 tones plus #151517, from skin tools/make_media.py) and the card count text colour
  (white 70%, `Color::WHITE.fade(0.7)`) are not tokens. They're design data. The 135° gradient is drawn as banded
  `gradient_h` plus clipped corners, because the renderer has no rounded/diagonal gradient.
- Picons are drawn at their decoded Contain size, so they don't scale 1.03 with the tile.
- The channel grid keeps every channel, so the last row can be short. The "whole rows" rule is applied as
  row-snapped scrolling (3 whole rows visible) rather than trimming.
- `Route::LiveGroup` carries the category name (per the task). The app has to map it back to the group id, so ids
  should be unique per name.
- Settings card uses `c::CARD`: skin `dialog_tint` #1C2027 isn't a token. Rows use e_pillon focus fill (SPEC);
  the skin used pure white. Title "Menu" as in skin. No confirmation step before Reboot/Power Off (not specced).
- Keyboard has no mockup. It follows skin.ember's keyboard style (plain glyph keys, focused key solid white with
  ink) with a 10-column alphabetical grid (digits on top, `- ' . &` filling row 4) and an action row
  Space/Delete/Clear/Search. No accented letters, since ember-data `text::norm` folds diacritics.

## Proposed shared changes
- `Command::SearchLive(String)` (or an `Outcome` flag) so the live-typing keyboard doesn't overload `Command::Search`.
- Token `DIALOG = #1C2027` (skin dialog_tint) for modal cards (settings, maybe OSD panels).
- Renderer: a rounded-rect linear gradient (angle + radius) would replace live.rs `tone_card` banding.
- Widgets to promote: `channel_tile` (also useful for an OSD channel strip), `scroll_to` (the Home whole-card scroll
  policy, also needed by other grids), `grid_move` (grid nav with Kodi-style landing on a shorter last row).
- Note: gallery `--shot` prints "wrote ..." many times per shot (try_shot runs again after exit), but it's harmless.
