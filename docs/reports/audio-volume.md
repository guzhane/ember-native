# audio-volume worker report (2026-11-30)

UI sounds coming and going, volume keys, the E-AC-3 `lavcac3enc` error, the remote's power
button, and the display wake path. The build is deployed (`ember.service` restarted, running).

## 1. UI sounds came and went

- **Logs:** the previous boot's journal had no `ember-sfx` error at all: no EBUSY, no stall, no
  ALSA error. The mute/unmute pairs in `shell.rs` (playback start/stop, standby/wake) balance.
- **Cause (inferred, not yet confirmed by ear):** ember-sfx opened `ember_hdmi` only when a
  sound played and closed it 3 s later. Every reopen starts a new HDMI audio stream. The
  soundbar needs a few hundred ms to lock onto it (longer after a Dolby bitstream), which is
  longer than a tap sound. So the first taps after any pause were swallowed, sounds came back
  during fast navigation, and went away again after a pause.
- **Fix (bounded, revised 11:45):** on the first sound after the device was closed,
  ember-sfx opens it and writes `Config::preroll` of silence first (Pi: 400 ms, a guess
  between the 300 and 500 ms suggested; the soundbar's lock time hasn't been measured by ear).
  Only that first sound is delayed. The device then stays open (streaming silence) for
  `idle_close` after the last sound (Pi: 20 s, covering a burst of navigation), then closes.
  Nothing is opened without a sound, and nothing is held while muted (playback, display
  asleep). An error, EBUSY or a stall closes it; the next sound after 2 s reopens it.
  `avail_min` is half the buffer: about 100 wakeups/s only while it is open, ~21 ms latency.
  An earlier version that held the device open 24/7 (1.25 % of a core) was replaced.
- **Logging:** each of these is logged once: mute, unmute, stall, "consuming again", "open
  again". `begin()` logs when the device isn't released in time.
- **Pi:**
  - **Window (ad-hoc run, one key on Home):** the device was closed before the key, open at
    48 kHz 1 s and 13 s after it, and closed at 22 s.
  - **Idle on Home (ember.service, 60 s, after the window expired, same per-thread
    /proc method as before):** 1.05 % of one core in total, all of it the main thread
    (spotlight cycling, 3.2 wakeups/s). ember-sfx: 0 wakeups, PCM closed. ember-input:
    0.1 wakeups/s.
- **Tests:** a pre-roll test: nothing opens without a sound, the first sample with sound
  comes after the pre-roll, and the device closes when the window ends. The idle-close
  and release tests are kept.

## 2. Volume keys → soundbar over HDMI-CEC

- **Before:** `Shell::volume` only touched mpv's volume, and only during playback. On the menus
  it did nothing, and with passthrough mpv's volume has no effect.
- **Now:** both remotes, on every screen. ember-input has `Input::volume(Volume::{Up,Down,Mute})`.
  It sends `<User Control Pressed>` (0x41/0x42/0x43) followed by `<User Control Released>` to
  LA 5.
- **Rate limit** (`volume.rs`, tested): held keys repeat at evdev speed, so one step per 150 ms;
  Mute at most once per 400 ms; nothing new while the previous pair is still being transmitted.
- **Presence:** `Input::audio_system()` tracks whether LA 5 answers: ACK/NACK on our frames,
  anything LA 5 sends, and `<Give Audio Status>` probes. It reads `Some(false)` while we have no
  logical address.
- **Fallback:** the app falls back to mpv's volume only in that case, and only during playback.
- **Level:** `Input::audio_volume()` returns the level from `<Report Audio Status>`, asked
  0.6 s after a key. It is logged as "audio system volume N". There is no toast; the soundbar
  has its own display.
- Volume and Power keys no longer trigger an Active Source claim.

## 3. `lavcac3enc` and E-AC-3

- **Cause:** for passthrough codecs, mpv puts the filter in front of an IEC 61937 bitstream.
  The conversion to floatp fails and the filter gets disabled. The 11-29 report's claim that
  "the filter lets it through" was wrong; corrected in docs/audio-passthrough.md.
- **Fix:**
  - `Config::audio_filter(mode, codec)` returns an empty `af` for codecs in `audio-spdif`.
  - In `Player`, an mpv `on_preloaded` hook (only on the Pi) predicts the audio track before
    the decoder starts and sets `af` for it. The prediction is the first en/eng track, else the
    default track, else the first one.
  - Once the track list shows the real selection, a wrong guess is corrected with one async
    reinit.
  - `set_aid` switches `af` before `aid`, and `set_audio_output` uses the playing track's codec.
- **Files touched:** `player.rs`/`ffi.rs` (hook binding + event arm) and the audio part of
  `options.rs`. Note for video-color: `cargo fmt -p ember-player -p ember-app` was run.
- **Pi, ad-hoc runs:**

  | File | ALSA | Filter error |
  |---|---|---|
  | eac351.mka | S16 / 2 ch / 192 kHz (passthrough) | none |
  | truehd51 | S16 / 48 kHz (re-encoded AC-3) | none |
  | sil_dts51 | S16 / 48 kHz (re-encoded) | none |
  | sil_flac71 | S16 / 48 kHz (re-encoded) | none |
  | AC-3 (h264-1080p-ac3.mkv) | S16 / 48 kHz (passthrough) | none |
  | truehd20 | S32 / 48 kHz (PCM) | none |

- **Not tested:** switching tracks inside one file (E-AC-3 → TrueHD); no such sample.

## 4. Remote power button

- Every node of the 1915:1025 dongle is grabbed, including System Control (event5) and the
  empty event6. Verified in the journal: event2–7 grabbed.
- `KEY_POWER`/`KEY_SLEEP`/`KEY_WAKEUP` map to the new `Key::Power`.
- **App:**
  - **Awake:** stops playback if any (the position is saved), then does the same as Settings →
    Turn off projector.
  - **Asleep:** `display_wake`, and the key is swallowed.
- Checked with scripted keys: "power key → standby", sfx muted; then "woken by the power key →
  awake", sfx unmuted.

## 5. Wake path, and the stuck CEC bus

- **Finding:** the CEC bus was stuck from at least 10:59 to the end of this work. dmesg shows
  `polling for LA 4/8/11 failed with tx_status=0x22` (arbitration lost, max retries) every few
  seconds. The kernel can't claim any logical address, so no frame leaves the Pi. Most likely
  a powered-off or deep-standby device on the HDMI chain is holding or loading the line. Until
  that clears, CEC volume and CEC wake cannot work, whatever the code does.
- **Wake** (`wake.rs`, tested):
  - `<Image View On>` is repeated every 1 s for 12 s, until the TV acknowledges it or reports
    "on".
  - The first attempt also sends UCP Power On Function (0x6D) to LA 5.
  - Every second attempt adds UCP 0x6D to LA 0. Never Power Toggle (0x40), which could turn the
    display off.
  - Without a logical address (hotplug low in deep standby), it sends `0xF0 0x04`: Image View
    On from Unregistered. The kernel allows this because this adapter has no NEEDS_HPD cap.
  - `Announcer::wake` now also announces when the address comes back within 20 s.
- **With the bus stuck, on the Pi:** 12 attempts, then one give-up line. The claim retry keeps
  backing off up to 60 s, and the repeated "logical address none" line is now logged only on
  change. ember-input makes 0 wakeups/s and the remotes over evdev keep working.

## Owner hands-on (when back at the projector)

1. **Unstick the bus:** with everything on, run on the Pi
   `cec-ctl -d0 | grep "Address Mask"`. If it shows 0x0000, unplug the soundbar's mains for 10 s
   and plug it back in; if still 0x0000, do the same with the projector. Then
   `sudo dmesg | tail` should stop showing "polling ... failed".
2. **UI sounds:** on Home, wait 10 s, then press Right once. Is there a tick? Wait 10 s and
   press it again. Expect a tick every time, including the first after a pause. Also play a
   Dolby film for 10 s, press Back, then press Right a few times: ticks should come back within
   about a second.
3. **Air-mouse volume:** on the menus, press Vol+ 3× and Vol− 3× (single presses), then hold
   Vol+ for 2 s, then Mute twice. Expect the soundbar's display to follow, and the journal to
   show `audio system (LA 5) answers` and `audio system volume N`.
4. **TV remote volume:** run `cec-ctl -d0 -M` on the Pi while pressing the projector remote's
   Vol+.
   - UCP 0x41 to LA 4 (us): rc-cec turns it into a key and we forward it to LA 5.
   - Sent straight to LA 5 (System Audio Mode): the projector already handles it.
   - Nothing on the bus: the projector doesn't forward volume, so use the air-mouse for volume.
   Report which.
5. **Power button:** press the air-mouse Power. The projector and soundbar should go to standby
   and the Pi keep running. Press Power again after 1 min, then after 10 min (deep standby).
   Does the projector come back? If not, look in the projector menu for HDMI-CEC / "HDMI Link"
   / "Device control" (on) and the standby mode ("Network"/"Quick"/"Normal" rather than
   "Eco"/"Low power"), which keeps CEC listening in standby. Exact names need the projector
   model.
6. **Hold-open check:** `journalctl -u ember | grep ember-sfx` should show no repeating
   "stopped consuming" lines while the projector is on.

## Verification

- `cargo test`: ember-input 44 (new: volume ×4, wake ×2, announce wake-while-unready, power
  key, every dongle node grabbed); ember-sfx 16 + 1 doctest; ember-player 21 + 13 integration.
- `cargo clippy` is clean for ember-input, ember-sfx, ember-player, ember-app and ember-core.
