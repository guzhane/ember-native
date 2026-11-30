# input-sfx worker report: ember-input + ember-sfx

Status 2026-11-29. Both crates build, test and lint clean on desktop (`-p ember-input -p ember-sfx`).
Their examples were cross-built for aarch64 and run on the dev Pi (`~/input-sfx/` there).

## Files

```
crates/ember-input/Cargo.toml                 deps: ember-core, libc
crates/ember-input/src/lib.rs                 Input, Config (public API)
crates/ember-input/src/keymap.rs              evdev code -> Key, repeat rule (tested)
crates/ember-input/src/evdev.rs               device classification, open + EVIOCSMASK + EVIOCGRAB
crates/ember-input/src/backend.rs             the thread: poll(eventfd, inotify, cec, evdev...), hotplug
crates/ember-input/src/cec.rs                 /dev/cec0: mode, log addrs, events, Active Source with backoff
crates/ember-input/src/claim.rs               when to re-claim the logical address after a failed claim (tested)
crates/ember-input/src/announce.rs            when to announce Active Source, power gate (tested)
crates/ember-input/src/cec_proto.rs           CEC frame parsing + replies, independent of the kernel (tested)
crates/ember-input/src/sys.rs                 ioctl numbers + linux/cec.h structs (size/number asserts)
crates/ember-input/examples/ember-input-dump.rs
crates/ember-input/scripts/cross-build-examples.sh   aarch64 build of both crates' examples (docker, runs as your uid)
crates/ember-sfx/Cargo.toml                   deps: alsa 0.12 (linux only)
crates/ember-sfx/src/lib.rs                   Sfx, Sound, Config (public API), embedded WAVs
crates/ember-sfx/src/wav.rs                   RIFF chunk walker, 16-bit PCM (tested)
crates/ember-sfx/src/mixer.rs                 voice mixing, clipping, 4-voice cap (tested)
crates/ember-sfx/src/output.rs                ALSA thread: open on demand, close on idle/mute
crates/ember-sfx/examples/ember-sfx-test.rs
```

## Public API

```rust
// ember-input
let input = ember_input::Input::start(|key: ember_core::input::Key| { /* runs on the input thread */ })?;
let input = ember_input::Input::start_with(ember_input::Config { grab, any_keyboard, cec_device, osd_name }, on_key)?;
drop(input); // stops the thread, ungrabs, releases the CEC logical address

// ember-sfx
let sfx = ember_sfx::Sfx::new(ember_sfx::Config::pi())?;   // Config::default() = ALSA "default"
sfx.play(ember_sfx::Sound::Cursor);   // Cursor, Click, Back, Out, Notify, Shutter (silent)
let r = sfx.mute();                    // never blocks; Released handshake
r.wait(ember_sfx::RELEASE_WAIT);       // -> bool, at most 200 ms: true once the PCM is closed
sfx.unmute();                         // never blocks
sfx.set_muted(true);                  // = mute().wait(RELEASE_WAIT), returns that bool
input.announce_active_source();       // CEC <Active Source> request; gated on the TV reporting "on" (cec-claim)
input.display_standby();              // <Standby> to TV (LA 0) and Audio System (LA 5); no self-announce until wake/key
input.display_wake();                 // <Image View On> to TV, then <Active Source>
input.display_power();                // -> Option<bool>: TV's last <Report Power Status> (true = on / turning on)
```

`Input::start` succeeds with no devices and no `/dev/cec0` (desktop case). It never calls back then.

## Design decisions

- **TV remote keys come from evdev, not CEC.** We set `CEC_LOG_ADDRS_FL_ALLOW_RC_PASSTHRU`, so the kernel's
  rc-cec keymap turns User Control Pressed/Released into keys on the `dw_hdmi` node. We grab and read that
  node with the other remotes. The same UCP messages also reach us as CEC follower, and `cec_proto::respond`
  ignores them, so each press arrives once. Why evdev: rc-core already handles press/release, autorepeat
  and the "Released never came" timeout, and every remote then shares one code path.
- **Mapping** (`keymap.rs`) is the task's list plus what rc-cec actually emits (checked with evtest on
  event7): `KEY_EXIT`→Back, `KEY_PLAYCD`/`KEY_PAUSECD`/`KEY_PLAY`/`KEY_PAUSE`→PlayPause, `KEY_STOPCD`→Stop,
  `KEY_ROOT_MENU`→Home, `KEY_SETUP`/`KEY_CONTEXT_MENU`→Menu, `KEY_KPENTER`→Ok. Only arrows emit on
  autorepeat (value 2).
- **Device selection:** USB 1915:1025 nodes plus any `BUS_CEC` (0x1e) node, each only if it advertises a
  mapped key. That skips the air-mouse's empty System Control node and event6. `Config::any_keyboard` also
  takes other keyboards. It is off by default because on a desktop it would grab your own keyboard.
- **EV_REL masking:** EVIOCSMASK leaves only EV_SYN+EV_KEY. The kernel needs `codes_size` in whole longs
  (8 bytes); 4 bytes gives EINVAL. The kernel drops empty SYN_REPORTs, so gyro motion never wakes us.
- **CEC identity:** Playback device, CEC 1.4, OSD name "Ember". Vendor ID is 0x000C03 (HDMI Licensing),
  the same neutral ID `cec-ctl` uses; we have no OUI of our own. The kernel answers Give Physical Address,
  Give OSD Name, Give Device Vendor ID and Get CEC Version itself and doesn't forward them, which the
  monitor confirms. We answer Give Device Power Status (on), Menu Request (activated), Request Active
  Source, Set Stream Path/Routing Change to our PA, and Abort. We send Feature Abort for other directed
  opcodes. Builders for all of these are unit-tested, including the kernel-owned ones in case a kernel
  forwards them.
- **Active Source** is sent 500 ms after the logical address is claimed, with resends at +0.5/1/3 s on
  failure. Sent immediately, it failed with "Tx Error, Max Retries" on every try (4/4, two runs). The
  kernel's own broadcasts and the TV's queries are on the bus at that moment. With the delay it went out OK
  on both runs. The physical address comes from the adapter (1.1.0.0 now). While it is f.f.f.f (failed boot
  EDID read) the kernel claims nothing, and we announce when the STATE_CHANGE event arrives after the DRM
  reprobe.
- **Existing CEC config:** logical addresses outlive the fd. On start we clear any existing config
  (S_LOG_ADDRS refuses with EBUSY otherwise). On drop we clear ours.
- **Sound device exclusivity:** `ember_hdmi` is hooks over a raw `hw` PCM with one substream, so it is
  exclusive with mpv passthrough. A second `aplay -D ember_hdmi` got "Device or resource busy" while
  ember-sfx held it. Two consequences:
  - Sfx opens the PCM only when a sound plays and closes it 3 s after the last one (`Config::idle_close`).
  - `set_muted(true)` waits (at most 200 ms since hardening, see docs/reports/hardening.md)
    until the PCM is closed.

  A failed open drops the sound, logs once, and backs off 2 s. Using `ember_hdmi` rather than `hw:` matters:
  its hook resets IEC958 to PCM. Read while sfx held it: AES0=0x04, so the non-audio bit is clear.
- **Format:** S16, 2 ch (mono WAVs are duplicated; the HDMI PCM has no mono), 48 kHz, 256-frame periods,
  1024-frame buffer (~21 ms latency). WAVs are embedded with `include_bytes!` (~45 KB), so the binary is
  self-contained. Shutter is a no-op per SPEC §3.

## Verification

Desktop (`CARGO_TARGET_DIR=target/input-sfx`):
- `cargo test -p ember-input -p ember-sfx`: 16 + 6 tests pass. They cover mapping, repeat rule, device
  classification, CEC parse/replies/feature-abort rules, ioctl numbers vs C headers, inotify parsing,
  start/drop without devices, WAV parsing incl. all bundled sounds, mixing/clipping.
- `cargo clippy -p ember-input -p ember-sfx --all-targets`: clean. The only warning is in ember-core.
- `ember-sfx-test null` and `nosuchdev` both run; the missing device is logged once.

Pi (`crates/ember-input/scripts/cross-build-examples.sh --copy ember@192.168.1.140`, then in `~/input-sfx`):
- `ember-input-dump` grabbed event2/3/4 (air-mouse keyboard, mouse and consumer nodes) and event7
  (`dw_hdmi`). While it ran, `evtest --grab /dev/input/event3` printed "This device is grabbed by another
  process". After SIGTERM it was free again.
- CEC: `cec-ctl -d0` showed LA 4 (Playback Device 1), OSD 'Ember', vendor 0x000c03, Allow RC Passthrough.
  `cec-ctl -M` showed our Active Source OK, and single replies to the TV's Give OSD Name, Give Physical
  Address, Give Device Vendor ID and Give Device Power Status. A "Playback Device 2" (LA 8) also on the bus
  queried our OSD name. On stop the LA mask went to 0x0000.
- Idle: 0 voluntary context switches in 5 s; the input thread sleeps in poll. The remote was at rest.
- Hotplug: de-authorizing the USB dongle (`/sys/bus/usb/devices/5-1/authorized` 0→1) released all three
  nodes, then grabbed them again.
- `ember-sfx-test ember_hdmi`: device opened at S16_LE/2ch/48000, period 256, buffer 1024, no errors. A
  concurrent opener got EBUSY. Mute closed the PCM in ~5 ms. The PCM closed by itself ~3 s after the last
  sound.
- Pi state restored: CEC reconfigured with `cec-ctl -d0 --playback` (LA 4, 'Playback', RC passthrough,
  as found). While testing I also sent one `cec-ctl --image-view-on` to the TV, which may have woken the
  projector. The binaries are left in `~/input-sfx/` for the hands-on steps.

## Needs changes outside my crates

- `ember_core::input::Key` needs **VolumeUp, VolumeDown, Mute**. SPEC §3 lists Volume, and both the
  `dw_hdmi` node (KEY_VOLUMEUP/DOWN/MUTE) and the air-mouse (KEY_MUTE) send them. They are unmapped now.
- `Cargo.lock` gained `ember-input`, `ember-sfx`, `alsa 0.12.1` and `alsa-sys 0.6.1`.
- Once ember-app depends on ember-sfx, `tools/pi/cross-build-app.sh` (pi-display worker) needs:
  - `libasound2-dev:arm64` and host `gcc libc6-dev` (for build scripts) in the image;
  - `PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_LIBDIR=/usr/lib/aarch64-linux-gnu/pkgconfig`.

  See my script.
- App integration:
  - call `sfx.set_muted(true)` before mpv opens `ember_hdmi`, and `false` after it closes;
  - forward keys from the input thread into the winit/DRM event loop (e.g. a channel plus a wakeup);
  - the service user needs the `input`, `video` (cec0) and `audio` groups (user `ember` already has them).
- I installed the `clippy` and `rustfmt` rustup components on the host toolchain. The docker image
  `ember-rust-xbuild:trixie` is new.
- Not done: CEC Standby/power (TV off → pause?), Image View On at app start (it would wake the projector).
  Both are product decisions.

## Hands-on steps for the owner (at the projector)

ssh to the Pi, `cd ~/input-sfx`.

1. **Keys, both remotes:** run `./ember-input-dump` (Ctrl+C in the ssh terminal stops it). Press every
   button once on the air-mouse, then on the TV remote. Expect exactly one line per press. Check:
   - OK may arrive as both BTN_LEFT and KEY_ENTER (two lines), and the arrows come on two nodes.
   - TV remote: arrows, OK, Back (Exit/Return), Play/Pause, Stop and the menu keys arrive.
   - Holding an arrow repeats; holding OK or Back prints one line.
   - Keys don't reach the tty1 console.
   - The TV/soundbar shows the input name "Ember".
   - Note any button that prints nothing (Home wasn't seen in Phase 0).
2. **Gyro mask:** while the dump runs, wave the air-mouse around without pressing anything, and in a second
   ssh session run:
   `pid=$(pgrep -x ember-input-dum); a=$(cat /proc/$pid/task/*/status | awk '/voluntary_ctxt/{s+=$2}END{print s}'); sleep 5; cat /proc/$pid/task/*/status | awk -v a=$a '/voluntary_ctxt/{s+=$2}END{print s-a}'`
   Expect 0, or close to it.
3. **Sounds:** `./ember-sfx-test ember_hdmi`. Check:
   - each sound is audible through the soundbar, Shutter is silent, and the cursor burst overlaps cleanly;
   - the click after "unmuted" is audible. Then run it again after ≥5 s of silence: is the **first**
     sound clipped while the soundbar locks onto the new PCM stream?
4. **Sound after passthrough:** play an AC-3 file with `tools/pi/playtest.sh` (or mpv with
   `--audio-spdif=ac3`), quit, then immediately run `./ember-sfx-test ember_hdmi`. Sounds should play as
   PCM, not as noise or silence.

## cec-claim worker (2026-11-30): claim retry, power gate, display power

**Bug.** After a restart the adapter sometimes stayed `configured: 0` with PA 1.1.0.0 (TV remote
dead). In dmesg each time: `polling for LA 4/8/11 failed with tx_status=0x0030` within ~4 ms,
i.e. every poll ended in a bus error (dw-hdmi `ERROR_INIT`). `cec_config_log_addr` treats that as
"address in use", the kernel unconfigures, and nothing ever retries. Seen twice: once on a plain
`systemctl restart` (dmesg 304.9, no hotplug around it), and once ~110 ms after the HDMI
`plugin` that follows the projector powering up (the kernel's own re-claim when the PA turns
valid again; ember's `open` never sees that one). Ruled out: the old process's Drop clear
racing the new claim, and our controller ACKing its own LA 4 poll. 40 back-to-back
`cec-ctl --clear` / `--playback` cycles with ember stopped never failed, and 28 service
restart/kill cycles didn't either. The trigger looks transient and outside ember-input, so the
fix is the retry.

**Fix (`claim.rs`, pure + tested).** Whenever the PA is valid and the mask is 0 (after our
`S_LOG_ADDRS`, or a state change), check the adapter (G_LOG_ADDRS + G_PHYS_ADDR) after 2 s. If it
is still unclaimed, clear and re-issue `S_LOG_ADDRS` after a backoff of 1 s, 2 s, 4 s ... up to
60 s, reset on success. EBUSY (the kernel is still configuring) rechecks after 250 ms without
growing the backoff. An invalid PA disarms it. Driven by `Cec::deadline`/`tick` (poll timeout).
There is no extra thread and no busy loop. `ALLOW_UNREG_FALLBACK` is deliberately not set: it
would leave the adapter "configured" at LA 15 and block the re-claim.

**Power gate (`announce.rs`).** The old binary's start-window `<Active Source>` woke the
projector from standby (09:33:26 claim -> Active Source due +500 ms -> projector HPD
plugout/plugin at 26.85). The announces nobody asked for at that moment (start window, app
`announce_active_source`) now first send `<Give Device Power Status>` to LA 0. They go ahead
only on "on" or "in transition to on". Standby, transition to standby, or no reply within
1.5 s skips the announce (logged). A key on our remote still announces without asking.

**Display power API.** `display_standby` sends `<Standby>` directed to LA 0 and LA 5 (a NACK
from 5 = no audio system, not logged), then suppresses every self-announce (start window, power
gate) until `display_wake` or a remote key. `display_wake` sends `<Image View On>` to LA 0, then
`<Active Source>`, and re-announces (gated) on a reconnect within 20 s, because power-up can
toggle HPD. `<System Audio Mode Request>` is not sent: the soundbar followed the TV on its own
(it broadcast `<Set System Audio Mode>`). `display_power` returns the TV's last reported power
state. It is asked 5 s after a claim and after standby/wake, and is also set by a `<Standby>`
from the TV. All three are non-blocking (flags on the eventfd) and are ignored (logged) with no
claimed address. `ember-input-dump` takes `standby` / `wake` / `announce` / `power` on stdin.

**Verified on the Pi** (projector in standby throughout, `cec-ctl -m` recording):
- Strict run (the new PID must log "logical address 4" and the status must show LA 4):
  20 `systemctl restart ember`: 20/20 within 0.64-0.86 s of the new process. 6
  `systemctl kill -s KILL ember` (Restart=always): 6/6 within 0.65-0.82 s. 0 re-claims needed.
  After every cycle the projector reported `standby`. Frames sent in the whole run: polls, the
  kernel's Report Physical Address and Device Vendor ID, and Give Device Power Status. No
  Active Source, no Image View On. An earlier run of 22 restarts and 6 kills gave the same
  result.
- Re-claim path: an external `cec-ctl --clear` under the running service gave LA 4 back
  3.2 s later, 3/3 times (`claiming again (attempt 1 ...)` in the journal).
- Dump test, service stopped: `power` -> `Some(false)`, `wake` -> projector on (it sent
  Request Active Source, we answered), `power` -> `Some(true)`, `standby` -> projector
  standby, `power` -> `Some(false)`.
- Real trigger: projector powered up (`cec-ctl --image-view-on`) with the service running. HPD
  did not toggle this time and LA 4 stayed claimed, so the failure did not reproduce. No real
  (bus-error) claim failure happened in any run: the retry has been exercised only through the
  external clear and the unit tests.
- `display_power` also re-asks 2 s after the TV broadcasts Report Physical Address, Request
  Active Source, Set Stream Path or Routing Change (what it sends when turned on with its own
  remote). Turning off with its own remote is seen only if the TV broadcasts `<Standby>`.
- The gate's "TV is on, so announce" path is unit-tested only (the projector stayed in standby).
  After `display_standby` the soundbar also reported standby.
- Not updated: `docs/reports/hardening.md`'s Active Source rules (they predate the power gate).
