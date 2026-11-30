# ui-browse report: Jellyfin + Trex pages

## Files
- crates/ember-ui/src/jellyfin/mod.rs (replaces src/jellyfin.rs): JellyfinScreen, JellyfinData, sample()/sample_data()
- crates/ember-ui/src/jellyfin/wall.rs (pub mod jellyfin::wall, used by trex): Poster, Tag, Grid (virtualized 8-col wall), draw_grid, draw_row, segmented_tabs, capsule, poster (card + NEW/#rank tag), unhandled(key), thousands()
- crates/ember-ui/src/trex.rs: TrexScreen, TrexData/TrexTab/Category, Filter, TrexQuery, ResultsRequest, sample()/sample_data()

## View models / API the app fills
- `Poster { item: ItemRef, title, image, watched, tag: Tag::{None, New, Rank(n)} }`
- Jellyfin: `JellyfinData { movies: Vec<Poster>, shows: Vec<Poster>, sort_label: "Newest added first" }` (already sorted; app sets Tag::New = unwatched and in the 8 newest, as the skin does). `JellyfinScreen::new(data, now)`, `set_data(data, now)` keeps focus/scroll, `kind()`.
- Trex: `TrexData { movies: TrexTab, shows: TrexTab, vod_label: "Trex" }`, `TrexTab { new, trending (Tag::Rank), categories: Vec<Category{id,name}>, years: Vec<i32> newest first }`.
  - `set_query(text, now)`: call it with the `Command::Search(text)` the keyboard returns (empty clears).
  - `filter() -> &Filter { text, category, year }` (per tab, like the skin), `kind()`.
  - Paging: after every key / set_query / set_page, drain `take_request() -> Option<ResultsRequest { generation, query: TrexQuery { kind, text, category(id), year, offset, limit: 64 } }>`. It asks for page 0 first, then for pages covering the visible rows + 2 rows as the wall scrolls; each page is asked for once. Answer with `set_page(generation, total, offset, items, now)` or `set_results(generation, first_page_items, total, now)`. A stale generation is dropped (returns false).
  - The app must hold JellyfinScreen/TrexScreen as concrete types to call these (no Screen trait change needed).

## Outcomes
- Jellyfin: Open(Route::Info(item)) on OK/Info on a poster; Changed for moves/tab switch; Ignored for Up from the tabs, Back (always), and shell keys (Home/Menu/PlayPause...); Consumed for arrows at an edge or OK on the current tab.
- Trex: Open(Route::Keyboard{title: "Search movies"/"Search shows", text: current}) from the search capsule; Open(Route::Info) on OK/Info on a poster; Changed for moves, tab switch, picker open/move/select/close, Back that clears a filter; Ignored for Up from the header, Back with nothing to clear, shell keys; Consumed for edge arrows, OK on a result whose page hasn't arrived, Down with no content.
- Back order (Trex): close the picker, then clear the active tab's search/filter (focus moves to the search capsule), then Ignored.

## Behaviour
- Wall: skin EmberWall geometry (x 96 + col*219, rows every 359 px; Jellyfin cards from y 250, Trex results from y 290). Clipped to exactly 2 whole rows (24 px pad for the ring and scale); scrolls by whole rows with a 240 ms Tween only when focus leaves them; draws only the rows that intersect the clip (unit-tested: 2 rows at rest, ≤3 mid-scroll, with 3000 items) and prefetches the next row's images.
- Up from wall row 0 goes to the tabs (Trex: the header control you left). Short last row: Down lands on its last item. Each Jellyfin tab keeps its own focus/scroll.
- Trex rows: New releases / Trending this week (+ "Trakt most-watched, available on Trex"), scroll by whole cards, the row you leave goes back to its first card, a ninth card peeks with a base-coloured fade on the right (skin scrim_r).
- Picker: drops down under its capsule, right-aligned; the page below the header is dimmed; one focus (white row, dark ink); the current value is amber with a check; entry 0 ("All categories"/"All years") clears; opens on the current value; 10 visible rows, Tween-scrolled, only visible rows drawn.
- Demo: the gallery sample answers its own requests inside key() from 3,000 synthetic titles (any category → 3,000; year/text filter them), so the results wall can be browsed with --keys.

## Screenshots checked
/tmp/ui-browse-jf0.png (initial), jf1 (deep focus, row scroll), jf-shows (Shows tab, 150 rows down in 2,400), tx0 (default rows), tx-tab (Shows tab focused), tx-search (search capsule focused), tx-row (trending focus, row 0 reset), tx-pick (category picker), tx-yearpick (year picker scrolled), tx-res (3,000 results, wall scrolled), tx-year (2025 results), tx-none ("No results", Down refused).
Not seen: "Searching…" caption and placeholder cards for pages that haven't arrived (the sync demo never shows them; the code paths are unit-tested). --stats prints nothing in shot mode, so no frame numbers.

## Deviations from the mockup
1. Results caption uses the skin copy "3,000 results   ·   Press Back to clear" (and "1 result", "No results", "Searching…"), not "N titles". One-word change in trex.rs draw_results if you want "titles".
2. Header follows skin.ember, which supersedes the mockup: a 236x48 Movies|Shows segmented control (focused = white with dark ink, selected = light thumb), and search/Category/Year capsules of 1006/320/130 px ending at x 1824. Search placeholder is "Search movies"/"Search shows" (skin) instead of "Search 23,000 movies".
3. Focus ring is the amber ring from the task/skin, not the mockup's white ring.
4. Jellyfin wall shows 2 whole rows (clip) instead of letting a third row peek, per "whole rows".
5. Empty states are a single dim line ("No movies in the library yet", "Nothing to browse yet"); the skin's Kodi "Set up VOD browsing" buttons don't apply.

## Proposed shared changes
- Promote to widgets: wall::segmented_tabs, wall::capsule (48 px, search icon / chevron), wall::poster (poster_card + NEW/#rank tag; or add a `tag` arg to poster_card), Grid + draw_grid + visible_rows, draw_row + row_scroll_target, unhandled(key).
- Screen trait: add a focus/blur hook (e.g. `fn set_active(&mut self, bool)`). After the shell takes focus to the top menu (Up → Ignored), or under the keyboard modal, a page still draws its own focus, so two things look focused.
