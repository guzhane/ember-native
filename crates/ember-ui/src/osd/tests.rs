use super::*;

fn ms(t0: Instant, n: u64) -> Instant {
    t0 + Duration::from_millis(n)
}

fn shown() -> (Osd, Instant) {
    let t0 = Instant::now();
    let mut osd = Osd::new(sample_state(), t0);
    osd.show(t0);
    (osd, t0)
}

fn cmd(o: Outcome) -> Command {
    match o {
        Outcome::Command(c) => c,
        other => panic!("expected a command, got {other:?}"),
    }
}

#[test]
fn labels() {
    assert_eq!(fmt_time(2530.0, true), "0:42:10");
    assert_eq!(fmt_time(70.0, false), "1:10");
    assert_eq!(fmt_clock(20 * 3600 + 30 * 60), "20:30");
    assert_eq!(fmt_clock(86_400 + 65 * 60), "01:05");
    assert_eq!(
        fileinfo_label(Some(1080), "", "ac3", Some(6)),
        "1080p · Dolby Digital 5.1"
    );
    assert_eq!(
        fileinfo_label(Some(2160), "HDR10", "truehd", Some(8)),
        "4K · HDR10 · Dolby TrueHD 7.1"
    );
    let t = track(1, "eng", "Commentary", "aac", Some(2), false);
    assert_eq!(track_label(&t, 1, true), "English · AAC 2.0 · Commentary");
    let t = Track {
        forced: true,
        ..track(2, "", "", "subrip", None, false)
    };
    assert_eq!(track_label(&t, 2, false), "Track 2 · SRT · Forced");
    // A title that only repeats the codec is dropped.
    let t = track(3, "tur", "AC3 5.1", "ac3", Some(6), false);
    assert_eq!(track_label(&t, 3, true), "Turkish · Dolby Digital 5.1");
}

#[test]
fn derived_times_and_ends() {
    let (osd, _) = shown();
    // Under an hour: m:ss, like Kodi's Player.Time.
    assert_eq!(osd.d.elapsed, "42:10");
    assert_eq!(osd.d.total, "58:24");
    assert_eq!(osd.d.remaining, "\u{2212}16:14");
    // 20:30:00 + 16:14 remaining
    assert_eq!(osd.d.ends, "Ends 20:46");
}

#[test]
fn hidden_keys() {
    let t0 = Instant::now();
    let mut osd = Osd::new(sample_state(), t0);
    assert!(!osd.visible());
    // Arrows only show it (bar focused), they do not seek.
    assert_eq!(osd.key(Key::Right, t0), Outcome::Changed);
    assert!(osd.visible());
    assert_eq!(osd.focus(), Focus::Bar);
    osd.hide(t0);
    assert_eq!(osd.key(Key::Ok, t0), Outcome::Changed);
    assert_eq!(osd.focus(), Focus::Button(0));
    // Back hides, a second Back stops.
    assert_eq!(osd.key(Key::Back, t0), Outcome::Changed);
    assert!(!osd.visible());
    assert_eq!(cmd(osd.key(Key::Back, t0)), Command::Stop);
}

#[test]
fn hidden_draws_nothing_and_idles() {
    let t0 = Instant::now();
    let mut osd = Osd::new(sample_state(), t0);
    let later = ms(t0, 10_000);
    assert!(!osd.animating(later));
    assert_eq!(osd.next_deadline(later), None);
    // Position updates while hidden don't ask for a redraw.
    assert!(!osd.update(|s| s.position += 1.0));
}

#[test]
fn position_updates_redraw_only_on_visible_change() {
    let (mut osd, _) = shown();
    assert!(!osd.update(|s| s.position += 0.1));
    assert!(osd.update(|s| s.position += 1.0));
}

#[test]
fn button_row_navigation() {
    let (mut osd, t0) = shown();
    assert_eq!(
        osd.buttons(),
        vec![
            Button::PlayPause,
            Button::Stop,
            Button::Audio,
            Button::Subtitles
        ]
    );
    assert_eq!(osd.key(Key::Left, t0), Outcome::Consumed);
    osd.key(Key::Right, t0);
    osd.key(Key::Right, t0);
    assert_eq!(osd.focus(), Focus::Button(2));
    osd.key(Key::Up, t0);
    assert_eq!(osd.focus(), Focus::Bar);
    osd.key(Key::Down, t0);
    assert_eq!(osd.focus(), Focus::Button(2), "returns to the last button");
    osd.key(Key::Left, t0);
    assert_eq!(cmd(osd.key(Key::Ok, t0)), Command::Stop);
}

#[test]
fn play_pause() {
    let (mut osd, t0) = shown();
    assert_eq!(cmd(osd.key(Key::Ok, t0)), Command::TogglePause);
    assert!(osd.state().paused);
    assert_eq!(osd.d.state, "Paused");
    assert_eq!(cmd(osd.key(Key::PlayPause, t0)), Command::TogglePause);
    assert!(!osd.state().paused);
    assert_eq!(cmd(osd.key(Key::Stop, t0)), Command::Stop);
}

#[test]
fn seek_steps_escalate_and_move_bar() {
    let (mut osd, t0) = shown();
    osd.key(Key::Up, t0);
    let pos0 = osd.state().position;
    assert_eq!(
        cmd(osd.key(Key::Right, ms(t0, 0))),
        Command::SeekRelative(10.0)
    );
    assert_eq!(
        cmd(osd.key(Key::Right, ms(t0, 300))),
        Command::SeekRelative(10.0)
    );
    assert_eq!(
        cmd(osd.key(Key::Right, ms(t0, 600))),
        Command::SeekRelative(30.0)
    );
    assert_eq!(
        cmd(osd.key(Key::Right, ms(t0, 900))),
        Command::SeekRelative(30.0)
    );
    assert_eq!(osd.display_pos(), pos0 + 80.0);
    assert_eq!(osd.d.state, "+1:20");
    // A slow press in the other direction starts over at 10 s.
    assert_eq!(
        cmd(osd.key(Key::Left, ms(t0, 2500))),
        Command::SeekRelative(-10.0)
    );
    assert_eq!(osd.d.state, "+1:10");
    // A stale position from the player does not snap the bar back ...
    osd.update(|s| s.position = pos0 + 5.0);
    assert_eq!(osd.display_pos(), pos0 + 70.0);
    // ... a close one takes over.
    osd.update(|s| s.position = pos0 + 70.5);
    assert_eq!(osd.display_pos(), pos0 + 70.5);
    // The offset label clears after the hold time.
    assert_eq!(osd.next_deadline(ms(t0, 2500)), Some(ms(t0, 5500)));
    assert!(osd.tick(ms(t0, 5500)));
    assert_eq!(osd.d.state, "");
}

#[test]
fn seek_clamps_to_duration() {
    let (mut osd, t0) = shown();
    osd.update(|s| s.position = s.duration - 4.0);
    osd.key(Key::Up, t0);
    assert_eq!(cmd(osd.key(Key::Right, t0)), Command::SeekRelative(4.0));
    assert_eq!(osd.key(Key::Right, ms(t0, 2000)), Outcome::Consumed);
}

#[test]
fn audio_picker() {
    let (mut osd, t0) = shown();
    osd.key(Key::Right, t0);
    osd.key(Key::Right, t0);
    assert_eq!(osd.key(Key::Ok, t0), Outcome::Changed);
    assert_eq!(
        osd.picker(),
        Some((PickerKind::Audio, 0)),
        "preselects the playing track"
    );
    osd.key(Key::Up, t0);
    osd.key(Key::Down, t0);
    osd.key(Key::Down, t0);
    osd.key(Key::Down, t0);
    assert_eq!(osd.picker(), Some((PickerKind::Audio, 2)));
    assert_eq!(cmd(osd.key(Key::Ok, t0)), Command::SetAudioTrack(3));
    assert_eq!(osd.picker(), None);
    assert!(osd.state().audio[2].selected && !osd.state().audio[0].selected);
    // Back closes a picker before it hides the OSD.
    osd.key(Key::Ok, t0);
    assert_eq!(osd.key(Key::Back, t0), Outcome::Changed);
    assert_eq!(osd.picker(), None);
    assert!(osd.visible());
}

#[test]
fn subtitle_picker_off() {
    let (mut osd, t0) = shown();
    for _ in 0..3 {
        osd.key(Key::Right, t0);
    }
    osd.key(Key::Ok, t0);
    assert_eq!(
        osd.picker(),
        Some((PickerKind::Subtitles, 0)),
        "Off is current"
    );
    osd.key(Key::Down, t0);
    assert_eq!(
        cmd(osd.key(Key::Ok, t0)),
        Command::SetSubtitleTrack(Some(1))
    );
    osd.key(Key::Ok, t0);
    assert_eq!(osd.picker(), Some((PickerKind::Subtitles, 1)));
    osd.key(Key::Up, t0);
    assert_eq!(cmd(osd.key(Key::Ok, t0)), Command::SetSubtitleTrack(None));
}

#[test]
fn auto_hide() {
    let (mut osd, t0) = shown();
    assert_eq!(osd.next_deadline(t0), Some(ms(t0, 5000)));
    assert!(!osd.tick(ms(t0, 4999)));
    osd.key(Key::Right, ms(t0, 3000));
    assert!(!osd.tick(ms(t0, 7999)));
    assert!(osd.tick(ms(t0, 8000)));
    assert!(!osd.visible());
    assert!(osd.animating(ms(t0, 8050)), "fades out");
    assert!(!osd.animating(ms(t0, 8200)));
    // Not while paused or with a picker open.
    osd.show(ms(t0, 9000));
    osd.key(Key::PlayPause, ms(t0, 9000));
    assert_eq!(osd.next_deadline(ms(t0, 9000)), None);
}

#[test]
fn live_has_channels_and_no_bar() {
    let t0 = Instant::now();
    let mut osd = Osd::new(sample_live_state("/art"), t0);
    osd.show(t0);
    assert_eq!(
        osd.buttons(),
        vec![
            Button::PlayPause,
            Button::Stop,
            Button::Audio,
            Button::Channels
        ]
    );
    assert_eq!(osd.d.ends, "Ends 22:00");
    assert_eq!(osd.key(Key::Up, t0), Outcome::Consumed, "no bar on live");
    for _ in 0..3 {
        osd.key(Key::Right, t0);
    }
    osd.key(Key::Ok, t0);
    assert_eq!(osd.picker(), Some((PickerKind::Channels, 0)));
    osd.key(Key::Down, t0);
    osd.key(Key::Down, t0);
    match cmd(osd.key(Key::Ok, t0)) {
        Command::ZapChannel(item) => assert_eq!(item.id, "ch2"),
        other => panic!("{other:?}"),
    }
    assert_eq!(osd.state().current_channel, 2);
}

#[test]
fn channel_list_scrolls_whole_rows() {
    let t0 = Instant::now();
    let mut st = sample_live_state("/art");
    let more = st.channels.clone();
    st.channels.extend(more.iter().cloned());
    st.channels.extend(more);
    let n = st.channels.len();
    let mut osd = Osd::new(st, t0);
    osd.show(t0);
    for _ in 0..3 {
        osd.key(Key::Right, t0);
    }
    osd.key(Key::Ok, t0);
    for _ in 0..n + 3 {
        osd.key(Key::Down, t0);
    }
    let p = osd.picker.as_ref().unwrap();
    assert_eq!(p.focus, n - 1);
    assert_eq!(p.top, n - CHANNEL_ROWS);
}

#[test]
fn picker_survives_shrinking_list() {
    let (mut osd, t0) = shown();
    osd.key(Key::Right, t0);
    osd.key(Key::Right, t0);
    osd.key(Key::Ok, t0);
    osd.key(Key::Down, t0);
    osd.key(Key::Down, t0);
    osd.update(|s| s.audio.truncate(1));
    assert_eq!(osd.picker(), Some((PickerKind::Audio, 0)));
    assert_eq!(cmd(osd.key(Key::Ok, t0)), Command::SetAudioTrack(1));
    // Emptied entirely: the picker closes.
    osd.key(Key::Ok, t0);
    osd.update(|s| s.audio.clear());
    assert_eq!(osd.picker(), None);
}

#[test]
fn show_and_resume_restart_idle_timer() {
    let t0 = Instant::now();
    let mut osd = Osd::new(sample_state(), t0);
    osd.show(ms(t0, 60_000));
    assert_eq!(osd.next_deadline(ms(t0, 60_000)), Some(ms(t0, 65_000)));
    assert!(!osd.tick(ms(t0, 60_001)));
    // Paused for a long time, then resumed by the player.
    osd.update(|s| s.paused = true);
    assert_eq!(osd.next_deadline(ms(t0, 90_000)), None);
    osd.update(|s| s.paused = false);
    assert_eq!(osd.next_deadline(ms(t0, 90_000)), Some(ms(t0, 90_000)));
    assert!(!osd.tick(ms(t0, 90_000)));
    assert!(osd.visible());
    assert_eq!(osd.next_deadline(ms(t0, 90_000)), Some(ms(t0, 95_000)));
}

#[test]
fn picker_ignores_position_updates() {
    let (mut osd, t0) = shown();
    osd.key(Key::Right, t0);
    osd.key(Key::Right, t0);
    osd.key(Key::Ok, t0);
    assert!(!osd.update(|s| s.position += 5.0));
    assert!(osd.update(|s| s.audio[1].selected = true));
}

fn find_state() -> PlaybackState {
    PlaybackState {
        can_find_subtitles: true,
        ..sample_state()
    }
}

/// Subtitles picker open with `Off` focused: Right x3 onto Subtitles, then Ok.
fn open_subtitles(osd: &mut Osd, t0: Instant) {
    for _ in 0..3 {
        osd.key(Key::Right, t0);
    }
    osd.key(Key::Ok, t0);
    assert_eq!(osd.picker(), Some((PickerKind::Subtitles, 0)));
}

#[test]
fn find_subtitles_absent_keeps_picker_unchanged() {
    let (mut osd, t0) = shown();
    assert_eq!(osd.picker_len(PickerKind::Subtitles), 1 + 4);
    open_subtitles(&mut osd, t0);
    // Four tracks: Down x4 reaches the last track, a fifth Down does nothing.
    for _ in 0..4 {
        osd.key(Key::Down, t0);
    }
    assert_eq!(osd.picker(), Some((PickerKind::Subtitles, 4)));
    assert_eq!(osd.key(Key::Down, t0), Outcome::Consumed);
    assert_eq!(
        cmd(osd.key(Key::Ok, t0)),
        Command::SetSubtitleTrack(Some(4))
    );
    assert!(!osd.state().finding_subtitles);
}

#[test]
fn find_subtitles_action_row_emits_command() {
    let t0 = Instant::now();
    let mut osd = Osd::new(find_state(), t0);
    osd.show(t0);
    assert_eq!(osd.picker_len(PickerKind::Subtitles), 1 + 4 + 1);
    open_subtitles(&mut osd, t0);
    // The action row sits after the four tracks: index 5.
    for _ in 0..5 {
        osd.key(Key::Down, t0);
    }
    assert_eq!(osd.picker(), Some((PickerKind::Subtitles, 5)));
    assert_eq!(cmd(osd.key(Key::Ok, t0)), Command::FindSubtitles);
    assert!(osd.state().finding_subtitles);
    assert_eq!(osd.picker(), None, "the picker closes");
}

#[test]
fn find_subtitles_not_repeated_while_searching() {
    let t0 = Instant::now();
    let mut osd = Osd::new(
        PlaybackState {
            finding_subtitles: true,
            ..find_state()
        },
        t0,
    );
    osd.show(t0);
    open_subtitles(&mut osd, t0);
    for _ in 0..5 {
        osd.key(Key::Down, t0);
    }
    // Opening the picker shows the running search; Ok on it must not start another.
    assert_eq!(osd.key(Key::Ok, t0), Outcome::Changed);
    assert_eq!(osd.picker(), None);
    assert!(osd.state().finding_subtitles);
}

#[test]
fn subtitle_notice_redraws_while_hidden() {
    let t0 = Instant::now();
    let mut osd = Osd::new(sample_state(), t0);
    assert!(!osd.visible());
    assert!(osd.update(|s| s.subtitle_notice = "Added English subtitle".into()));
    assert!(osd.update(|s| s.subtitle_notice.clear()));
    assert!(!osd.update(|s| s.position += 1.0));
}

// ---- Up-next card -------------------------------------------------------------------

fn card(countdown: u8) -> Option<UpNextModel> {
    Some(UpNextModel {
        title: "The Fog Comes In".into(),
        label: "S1 · E8".into(),
        thumb: String::new(),
        countdown: Some(countdown),
    })
}

#[test]
fn up_next_owns_arrows_ok_back() {
    let t0 = Instant::now();
    let mut osd = Osd::new(sample_state(), t0);
    assert_eq!(osd.up_next_focus(), None);
    assert!(osd.update(|s| s.up_next = card(10)), "appearing redraws while hidden");
    assert_eq!(osd.up_next_focus(), Some(UpNextButton::PlayNow));
    assert_eq!(osd.key(Key::Left, t0), Outcome::Consumed);
    assert_eq!(osd.key(Key::Right, t0), Outcome::Changed);
    assert_eq!(osd.up_next_focus(), Some(UpNextButton::Cancel));
    assert!(!osd.visible(), "arrows don't bring the OSD up");
    assert_eq!(cmd(osd.key(Key::Ok, t0)), Command::CancelUpNext);
    assert_eq!(osd.key(Key::Left, t0), Outcome::Changed);
    assert_eq!(cmd(osd.key(Key::Ok, t0)), Command::PlayNext);
    assert_eq!(cmd(osd.key(Key::Back, t0)), Command::CancelUpNext, "Back = Cancel, not Stop");
    // Transport keys still reach the player; pausing doesn't take the remote from the card.
    assert_eq!(cmd(osd.key(Key::PlayPause, t0)), Command::TogglePause);
    assert!(osd.state().paused);
    assert!(!osd.visible());
    assert_eq!(cmd(osd.key(Key::Back, t0)), Command::CancelUpNext);
    assert_eq!(cmd(osd.key(Key::PlayPause, t0)), Command::TogglePause);
    assert_eq!(cmd(osd.key(Key::Stop, t0)), Command::Stop);
    assert_eq!(osd.key(Key::Home, t0), Outcome::Ignored);
}

#[test]
fn up_next_countdown_redraws_and_osd_can_still_seek() {
    let t0 = Instant::now();
    let mut osd = Osd::new(sample_state(), t0);
    osd.update(|s| s.up_next = card(10));
    assert!(osd.update(|s| s.up_next = card(9)), "countdown tick redraws");
    assert!(!osd.update(|s| s.up_next = card(9)));
    // Up brings the OSD (bar) up; then Left/Right seek, Back hides it, the card owns keys again.
    assert_eq!(osd.key(Key::Up, t0), Outcome::Changed);
    assert!(osd.visible());
    assert_eq!(osd.focus(), Focus::Bar);
    assert_eq!(cmd(osd.key(Key::Left, t0)), Command::SeekRelative(-10.0));
    assert_eq!(osd.key(Key::Back, t0), Outcome::Changed);
    assert!(!osd.visible());
    assert_eq!(cmd(osd.key(Key::Back, t0)), Command::CancelUpNext);
    assert!(osd.update(|s| s.up_next = None));
    assert_eq!(osd.up_next_focus(), None);
    assert_eq!(cmd(osd.key(Key::Back, t0)), Command::Stop, "no card: Back stops again");
}

#[test]
fn up_next_hides_osd_and_refocuses_on_reappear() {
    let (mut osd, t0) = shown();
    osd.key(Key::Right, t0);
    osd.key(Key::Right, t0);
    osd.key(Key::Ok, t0); // Audio picker
    assert!(osd.picker().is_some());
    osd.update(|s| s.up_next = card(10));
    assert!(!osd.visible(), "the OSD hides when the card appears");
    assert!(osd.picker().is_none());
    assert_eq!(osd.next_deadline(t0), Some(t0), "fades start at the next tick");
    // Raised again before that tick: the tick must not fade it out.
    let mut raced = Osd::new(sample_state(), t0);
    raced.update(|s| s.up_next = card(10));
    raced.key(Key::Up, t0);
    raced.tick(ms(t0, 16));
    assert!(raced.visible());
    assert!(!raced.animating(ms(t0, 400)));
    let raced_shows = raced.fade.get(ms(t0, 400));
    assert_eq!(raced_shows, 1.0, "the raised OSD stays drawn");
    let t1 = ms(t0, 16);
    assert!(osd.tick(t1));
    assert!(osd.animating(t1));
    assert!(!osd.animating(ms(t0, 400)));
    osd.key(Key::Right, t1);
    assert_eq!(osd.up_next_focus(), Some(UpNextButton::Cancel));
    // Updates while shown keep the focus.
    osd.update(|s| s.up_next = card(9));
    assert_eq!(osd.up_next_focus(), Some(UpNextButton::Cancel));
    // Seeked back out of the window, then the card appears again: Play now is focused.
    osd.update(|s| s.up_next = None);
    osd.update(|s| s.up_next = card(10));
    assert_eq!(osd.up_next_focus(), Some(UpNextButton::PlayNow));
}
