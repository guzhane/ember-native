# ui-info report: unified Info page (crates/ember-ui/src/info.rs)

## Files
- crates/ember-ui/src/info.rs (only file touched). Gallery names: `info-movie` (Saltburn), `info-show` (Widow's Bay).

## API the app fills
- `InfoScreen::new(view: InfoView, now)` -> impl `Screen`.
- `InfoView { item: ItemRef (kind Movie|Show decides layout), title, year: Option<i32>, runtime_mins, genres, ratings: Ratings{imdb,rt,aud}, fileinfo, plot, backdrop, logo, poster, watched, resume_secs, in_my_list, next_up: Option<NextUp{item,season,episode,resume_secs}>, seasons: Vec<SeasonView{number,label,episodes: Vec<EpisodeView>}>, crew: String ("Directed by …"/"Created by …"), cast: Vec<Person{name,role,image}> }`
- `EpisodeView { item, season, episode, title, thumb, duration_secs, watched, resume_secs, progress }`. Field names follow ember-data `Details` / `Episode` / `Person` / `Ratings`.
- `InfoScreen::set_clock(hour, minute) -> bool` (needs redraw). The app calls it each minute. `Ends HH:MM` = clock + runtime − resume. Movies only.
- `InfoScreen::set_episodes(season_number, Vec<EpisodeView>, now)` for episodes that arrive late.
- Line 1 text is built from year · runtime (or "N seasons") · genres · Ends. The app passes the parts, not a preformatted meta string.

## Outcomes
- Play/Resume button (OK or PlayPause): `Play(PlayRequest{item, resume})`. Movies use the item itself; shows use next_up. `resume` is `Some(secs)` when > 0.
- Episode OK/PlayPause: `Play` for that episode with its resume point.
- Mark: `Command::SetWatched{item, watched}`. Applied optimistically: the label flips; a movie marked watched loses its resume point (label goes back to Play); a show flips all its episodes and clears their progress.
- My List: `Command::SetMyList{item, on}`. The label flips between Add to My List and In My List.
- Back: `Outcome::Back`.
- Arrows/OK at an edge return `Consumed`. Home/Menu/Info/Stop return `Ignored` so the shell can handle them.

## Navigation (follows T094 and the skin)
- The page opens on the first button (Play, or Mark when there is nothing to play).
- Down goes buttons → season pills → episodes; Up goes back and returns to the last-used button.
- Shows open on the next_up episode's season, with that episode in view (episodes 5-9 shown, as in the mockup).
- Left/Right on the season pills change the season and reset to episode 1. 7 pills are visible and the row scrolls with the selection.
- The episode row scrolls with a 220 ms tween and keeps the focused card in slot ≤2 where possible.
- Focusing Cast (shows) cross-fades the seasons/episodes into the Cast & Crew row over 200 ms. Down on Cast stays on Cast; Left restores the episodes. The cast row is never focusable.
- `animating()` covers the focus, scroll and swap tweens. No `next_deadline`.

## Verification
- 9 unit tests (key sequences): full show path, cast swap, optimistic flips, movie buttons and Ends, hidden buttons (no next_up / empty cast), late episodes and season reset, 12-season scrolling, global keys passed through.
- `cargo clippy -p ember-ui --all-targets` reports no warnings from info.rs.
- I first ran these in an isolated copy with the other modules stubbed, because the crate was broken by other modules at the time. I then re-ran them in the real crate once it built again: 9/9 pass.
- Screenshots I looked at:
  - /tmp/ui-info-movie.png: movie with fileinfo on line 2, Ends 22:41, 9 cast discs (one is the plain fallback disc).
  - /tmp/ui-info-movie-mark.png: movie with Mark focused.
  - /tmp/ui-info-show.png: show opened on Resume S1·E7; no fileinfo, so the source icon closes line 1.
  - /tmp/ui-info-season.png: season pill focused (white pill + amber ring).
  - /tmp/ui-info-ep.png: episode 7 focused (ring, 1.03 scale, "31m left").
  - /tmp/ui-info-cast.png and /tmp/ui-info-cast-real.png: Cast focused, "Created by" + cast row.
  - /tmp/ui-info-noart.png: missing art, showing the 64px title fallback and plain cards.
- Not verified: the no-backdrop poster branch (520x780 poster on the right, 6 cast slots). The gallery samples can't reach it.

## Deviations from the mockup/skin (and why)
- **No Cast button on movies.** The cast row is always shown there, as in the skin/T094. A Cast button on a movie would change nothing, and SPEC §4 rules out unusable controls.
- **Action row is the task's list.** Play/Resume, Mark watched/unwatched, Cast, My List. The mockup's "Play from start" and the skin's "Episodes" button are dropped. Mark watched is also shown on shows (the skin hides it).
- **`Ends HH:MM` is on line 1** after the genres, per the task, SPEC §5.5 and the ember-data comment. The skin puts it on line 2.
- **Ratings come before the source icon**, as on ember-app's Home meta row. The mockup's Info frame puts the icon first.
- **Play icon on the Play button**, as in the mockup. The skin has none.
- **Episode cards use radius 12** (shared `landscape_card`), not the skin's 10. The watched grey bar is drawn on top of the card by this module.
- **Every episode shows its duration** (or "Xm left" when resuming). The task asks for duration; the mockup shows it only on the resumed card.
- **The title fallback is one line**, ellipsised. The skin allows two.
- **Shows open on the next-up episode**, not S1E1 as the skin does. This matches the mockup, where E7 is focused with E5-9 in view.
- **Sample data:** the mockup has no headshots, so poster images stand in for cast photos. Episode titles 1-4 and 10 and the cast names are invented.

## Proposed shared changes
- `widgets::landscape_card`: add `radius` and `watched` parameters. The watched bar should be a grey `c::WATCHED` bar where the progress bar goes.
- Promote `info::action_button` to widgets as the Info/OSD button: 66 high, radius 12, 32 px padding, solid white with ink when focused, `e_btn` otherwise, optional play icon.
- The shell needs access to the concrete `InfoScreen`, or new trait hooks, to call `set_clock` and `set_episodes`. Possible trait additions: `fn set_clock(&mut self, h, m) -> bool` (default false), or a generic `fn on_data(...)`.
- There is no Outcome for "season N selected, please load its episodes". Possible addition: `Command::LoadSeason{show: ItemRef, season: i32}`, or the app pre-fills every season.
