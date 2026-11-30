# ui-osd report (crates/ember-ui/src/osd)

Files: src/osd/mod.rs, src/osd/tests.rs (17 tests), src/osd/icons/osd_{play,pause,stop,audio,subs,channels}.png (copied from skin.ember media). src/osd.rs deleted. sample()/sample_live() kept.

Reference: the mockup has no player screen, so geometry/copy follow skin.ember Includes_EmberOSD.xml, VideoOSD.xml, DialogSeekBar.xml, ember_streams.py, make_osd_media.py (scrim stops), make_media.py (scrim_t).

## API the app fills
- Osd::new(PlaybackState, now) gives a hidden OSD. Osd::show(now) / hide(now) / visible() / state().
- Osd::update(|s| ...) -> bool (redraw needed; false while hidden, and for position changes only when a time label or a bar pixel moves). Osd::set_state(st) for a new item.
- PlaybackState { title, subtitle ("S1 · E7 · Title" / "101 · TRT 1 · 21:00 – 22:00"), fileinfo, position, duration, cached (s buffered ahead), paused, audio: Vec<Track>, subtitles: Vec<Track>, clock (local secs since midnight), live, live_end (secs since midnight), channels: Vec<Channel>, current_channel }
- Track { id, lang, title, codec, channels, forced, hearing_impaired, selected } mirrors ember_player::Track. Channel { item: ItemRef, number, name, now, logo }.
- Pure helpers: fileinfo_label(height, hdr, codec, channels) gives "1080p · Dolby Digital 5.1"; track_label, codec_name, language_name, fmt_time, fmt_clock.
- Contract: set clock together with position (if it only ticks once a minute, Ends can flip by a minute). Call tick at next_deadline and re-query next_deadline after update/key.

## Outcomes emitted
Command::TogglePause (PlayPause key, Play button, OK on the bar; paused is flipped optimistically), Command::Stop (Stop key, Stop button, Back while hidden), Command::SeekRelative(±10, then ±30 from the 3rd quick press within 700 ms, clamped to [0, duration]), SetAudioTrack(id), SetSubtitleTrack(Some(id)|None), ZapChannel(item). Otherwise Changed/Consumed; Home/Menu are Ignored. Outcome::Back is never emitted.

## Behaviour
Hidden: draws nothing, animating false, no deadline. OK/Down/Info show it on Play; Left/Right/Up show it with the bar focused (no seek). Visible: Back closes the picker, otherwise hides (150 ms fade). Up from the buttons goes to the bar (not on live), Up/Down return to the last button. The bar seeks optimistically: the target is held until the player reports within 1.5 s, or for 3 s. An amber "+1:20" offset label shows during that time. Auto-hide after 5 s idle, except while paused or with a picker open. Fade in 200 ms with a 40 px rise.

## Screenshots checked
/tmp/claude-1000/-home-ged-Projects-active-ember-native/153b018b-76fd-4811-8619-0d51b5142dd1/scratchpad/osd-a.png, osd-bar.png, osd-seek.png, osd-paused.png, osd-audio.png, osd-subs.png, osd-hidden.png, live-a.png, live-ch.png

## Deviations
- Button order follows the skin: Play/Pause, Stop, Audio, Subtitles, Channels (the task listed Stop last).
- Times follow the skin: "elapsed / total" on the left; state, −remaining and "Ends HH:MM" on the right. Under 1 h it uses m:ss like Kodi.
- File info is faint text after the sub line, as in the skin, not a boxed badge.
- Pills and picker rows use a white-fill crossfade (120 ms), with no ring or scale (rule: focused buttons solid white).
- The picker and channel list are a custom DIM_BG panel anchored above their button, replacing Kodi's select dialog and PVR channel OSD. The selected row is amber with a check. Lists window whole rows (8 / 7).
- No auto-hide while paused (the skin keeps the seek panel up while paused).
- Subtitles button is hidden on live when there are no subtitle tracks (skin rule).

## Proposed shared changes
- Promote src/osd/icons/*.png to assets/icons so icon!() works.
- Add a token for the nib's dark edge (currently INK.fade(0.35)).
- Add codec_profile to Track so DTS-HD MA and Atmos are worded right (now DTS / Dolby TrueHD).
- Pi check: a keyframe seek that lands more than 1.5 s from the target freezes the bar for up to 3 s, then it jumps.
