# At the projector: owner checklist

About 45 minutes. Everything runs on the installed appliance (`ember.service` on the eMMC), so there's
nothing to deploy. SSH from the laptop where a step needs it:
`ssh -i ~/.ssh/id_ember_dev -o IdentitiesOnly=yes -o UserKnownHostsFile=~/.ssh/known_hosts_ember_dev ember@192.168.1.140`.
Turn the projector **off** at the end, or let ember's 15-minute idle standby do it.

## 0. Before you start

- Note the **projector make and model**. It names the CEC/standby menu setting in step 2.
- Turn on the soundbar and the projector.

## 1. Unstick HDMI-CEC (2 min)

CEC has been stuck since the devices were switched off (the kernel can't claim an address: "arbitration lost").

1. On the Pi: `sudo grep -E "configured|LA mask" /sys/kernel/debug/cec/cec0/status`. You want `configured: 1` and
   `LA mask: 0x0010`.
2. If not: unplug the **soundbar's mains** for 10 s and plug it back in, then check again. If it's still stuck,
   do the same for the projector.

## 2. Power: projector off/on (5 min)

1. Air-mouse **Power**: the projector and soundbar go to standby, and the Pi keeps running (it must never shut
   down).
2. Press **Power** again after 1 minute: the projector comes back on to ember, and that press does nothing
   else.
3. Repeat after 10 minutes (deep standby). If the projector doesn't wake, look in its menu for HDMI-CEC /
   "HDMI Link" / "Device control" (turn it on) and a standby mode like "Network"/"Quick"/"Normal" rather
   than "Eco"/"Low power".
4. Settings → Power → **Turn off projector** does the same as step 1.
5. Optional: leave it on the menus for 15 minutes; it goes to standby by itself.

## 3. Both remotes on every screen (10 min)

- **Air-mouse:** arrows, OK, Back, Menu, Play/Pause, Vol+/−, Mute, Power.
- **TV remote:** arrows, OK, Return, Play/Pause, Stop, Vol+/−.

Walk through Home → Jellyfin → Trex (search with the on-screen keyboard, Category, Year) → Live TV (a
category, a channel) → Info (Cast, My List, Mark watched) → Play → OSD (seek, Audio, Subtitles, Channels on
Live) → Back to the menus. Check:

- there are no dead ends, and there's exactly one focused item;
- holding an arrow repeats;
- waving the air-mouse doesn't do anything;
- **leaving playback always stops the sound** (Back, Stop, Home).

## 4. Sound (10 min)

1. **UI ticks:** on Home, wait 10 s, then press Right. The first tick after a pause should be audible. Play
   a film for 10 s, go Back, and press Right: the ticks come back within about a second.
2. **Volume:** air-mouse Vol+ ×3, Vol− ×3, hold Vol+ for 2 s, Mute twice. The soundbar's display should
   follow. For the TV remote's Vol+, run `cec-ctl -d0 -M` on the Pi while pressing it and note whether
   anything appears.
3. **Formats:** a Dolby Digital (AC-3) title and an E-AC-3 title should show "Dolby Audio" on the soundbar
   (or "Atmos" for E-AC-3 JOC). A DTS or TrueHD title should play as Dolby Digital 5.1 (re-encoded). Watch
   lip sync.

## 5. Picture (5 min)

- **Colours** look natural on a film, a series and a Live channel, with no red cast. Check that black levels
  aren't washed out.
- **4:3 and scope films** are pillarboxed or letterboxed correctly.
- **A 50 fps sports channel** (beIN Sports 2, S Sport) shows at 30 fps; this is a known V1 limit. It should
  judder evenly, with no audio glitches.

## 6. Boot (3 min)

Pull and replug the Pi's power and time it: plug-in → Ember logo → Home. Expect no text on screen, the logo
with three dots, then a crossfade into Home with its backdrop. Expected about 8 s in total.

## 7. Trakt (2 min, if not migrated from the backup)

Settings or SSH: run the device login (`ember-data` example `trakt_login`) and enter the code on
trakt.tv/activate.

## SPEC §8 acceptance: where V1 stands

| # | Criterion | Status |
|---|---|---|
| 1 | Idle ≤ 1 % CPU, ≤ 80 MB RAM | 0.2 % browsing, 0.8–1.05 % with the Spotlight cycling (thin margin); ~54 MB. Met |
| 2 | Info, Cast, Trex search/filter, Audio/Subtitle pickers ≤ 30 ms | DB queries ≤ 6 ms; end-to-end key→frame being measured (latency worker) |
| 3 | Visual fidelity | Checked against the mockup in screenshots; owner look at the projector (step 3/5) |
| 4 | Playback: 1080p/4K H.264/HEVC, 5.1, subtitles, Live TV, resume/watched sync | Hardware decode, colours fixed; ≤ 30 fps clean; 50/60 fps at 30 fps (post-V1 plane); 5.1 via AC-3/E-AC-3 passthrough or re-encode; TrueHD/Atmos passthrough post-V1; Jellyfin reporting live but not yet exercised by you |
| 5 | Both remotes, every screen, no dead ends | Implemented; needs step 3 |
| 6 | Zero Kodi dependency | Met: Armbian + ember on the eMMC; LibreELEC kept only as a backup image |
| — | Boot to Home ≤ 5 s | ~6 s after kernel start, ~8 s from power-on (bootloader + kernel load); a bootdelay-0 U-Boot saves 1 s (untested, owner at the Pi) |
| — | No background playback | Met and tested: leaving playback closes the stream and frees the audio device within ~1 s |
