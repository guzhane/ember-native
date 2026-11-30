# hardening worker report: ember-input + ember-sfx review findings

Status 2026-11-29. Closes review findings **F5, F8, F9** (docs/reports/review.md), plus the
USB-dongle re-enumeration check from docs/reports/integrate.md. Only `crates/ember-input` and
`crates/ember-sfx` changed, plus a TDIR/DEST parameter in the cross-build script. ember-app
needs no change; `cargo check -p ember-app` passes against the new API.

## F5: `Sfx::set_muted` could stall the UI thread (closed)

Before: `set_muted` waited on an unbounded ack. The sfx thread answered only between
*blocking* ALSA writes, so a sink that stopped consuming could freeze the UI for ~10 s.

Now:
- The PCM is opened **non-blocking** (`crates/ember-sfx/src/output.rs`). `writei` returns
  `EAGAIN`, which is handled before `try_recover`, and the thread sleeps on the device with
  `snd_pcm_wait` for at most 10 ms (`player::WAIT_MS`) before checking commands again. A busy
  device fails the open with EBUSY instead of waiting.
- **Stall guard:** if the device accepts no frame for 750 ms (`player::STALL`), the thread
  closes it, logs once, and backs off 2 s. It no longer holds `ember_hdmi` against a dead sink.
  Idle close now uses the wall clock (3 s after the last sound), not frames written.
- **Mute handshake** (`crates/ember-sfx/src/lib.rs`):
  - `Sfx::mute() -> Released` never blocks.
  - `Released::wait(timeout) -> bool` returns `true` once the PCM is really closed (or the
    sound thread is gone). `Released::is_released()` checks without waiting.
  - `Sfx::unmute()` never blocks.
  - `Sfx::set_muted(true)` is `mute().wait(RELEASE_WAIT)`, with `RELEASE_WAIT` = 200 ms. It now
    returns that `bool`. `set_muted(false)` never waits and returns `true`.
  - "Released" is published only after the `Sink` is dropped. The open is gated under the same
    lock (`Shared::begin_open`/`end_open`), so a `Play` queued before the mute cannot reopen the
    device after the caller saw "released". A sequence number per mute stops a stale release
    from satisfying a newer mute.
- The thread's logic lives in a backend-independent `player.rs`, behind a small `Sink` trait.
  This lets the unit tests use a fake device that never accepts frames.

**App (ember-app, polish worker): no change required.** `shell.rs:981` `s.set_muted(true);`
now waits at most 200 ms. The `bool` result can be ignored (it is not `#[must_use]`). The
other two calls (`set_muted(false)`) no longer wait at all. Optional, recommended change at
`crates/ember-app/src/shell.rs:980-982`:

```rust
// The Pi's HDMI PCM is exclusive: release it before mpv opens it.
if let Some(s) = &self.sfx {
    if !s.mute().wait(ember_sfx::RELEASE_WAIT) {
        eprintln!("ember: sound device not released in time; mpv may find it busy");
    }
}
```

The unmute calls at 1002 and 1085 can become `s.unmute()`. That is the same behaviour, just
clearer.

## F8: CEC adapter error made the input thread spin (closed)

`crates/ember-input/src/backend.rs`:
- **POLLERR/POLLHUP/POLLNVAL on the CEC fd** drops the adapter (logged) and schedules a reopen.
  The backoff doubles from 1 s to 60 s and resets once an adapter has stayed up for 60 s.
- **Hotplug of the adapter:** while the adapter is *not* open, inotify watches the CEC
  node's parent directory (`/dev`), filtered to the node's name. `IN_CREATE`, or `IN_ATTRIB`
  (udev fixing permissions), reopens it. While it is open, there is no `/dev` watch (see the
  dongle section): its removal shows up as POLLERR/POLLHUP on the fd.
  - A **missing** node is not polled on a timer: we wait for inotify. The watch is added
    first, and the node checked afterwards, so a node created in between is not missed.
  - A node that **exists but fails to open** (EACCES, EBUSY, an ioctl error) uses the backoff
    timer.
- **A reopen is a reconnect, not a start:** it does not announce Active Source (see F9).
- The **inotify fd** gets the same treatment: an error turns hotplug off with a log line
  instead of spinning.
- **Evdev fds** with an error flag are removed even if `read` did not fail.
- The app can request an announce while no adapter is open. The request is remembered and
  sent once the adapter is open and ready.

## F9: Active Source on every HDMI reconnect (closed in code; confirm on the TV)

The policy is a pure state machine in `crates/ember-input/src/announce.rs`, documented in its
module docs and unit-tested.

We announce `<Active Source>` only:
1. **At start:** once, when the adapter first becomes ready within 60 s of `Input::start`. A
   boot with the TV off therefore does not announce hours later, when the TV is turned on.
2. **On a key while not the active source:** a key on one of our remotes (air-mouse or TV
   remote) triggers an announce, at most once per 5 s, and only while the adapter is ready.
   Nothing is queued for later.
3. **On request:** the new `Input::announce_active_source()`, non-blocking, which announces
   even if we think we are active.
4. **When the TV routes to us:** in reply to Set Stream Path, Routing Change or Routing
   Information naming our physical address (unchanged).

We now track whether we are the active source:
- **Set by** our own successful `<Active Source>` transmit, or Set Stream Path to our address.
- **Cleared by:**
  - another device's `<Active Source>`;
  - Set Stream Path, Routing Change or Routing Information to a path that does not lead to us
    (a switch or soundbar on our branch, e.g. 1.0.0.0, still counts as leading to us);
  - `<Standby>`;
  - losing the logical or physical address (an HPD reconnect).
- **`<Request Active Source>` is answered only while we are active.** TVs broadcast it at
  power-on. Answering it unconditionally would have reproduced F9 even with the reconnect path
  fixed.

**Trade-off:** suppose the owner was using Ember, and the TV power-cycles without sending
`<Standby>`. After the reconnect we no longer claim the TV. Most TVs return to their last input
on their own. If not, the first key on our remote switches it back.

## USB remote dongle re-enumeration

integrate.md notes `usb 5-1: reset` every ~1.5 s. These are resets, not disconnects: the
event nodes stay. What changed:
- **Keys are read before hotplug events are applied.** Before, `hotplug()` ran first, and the
  `fds[3..].zip(devices)` pairing could then be misaligned after a removal. Now ready nodes are
  read from a snapshot of the polled paths, then inotify is processed.
- **On IN_DELETE or IN_CREATE for a node we hold, the old fd is drained before release.** A key
  queued just before a re-enumeration is delivered.
- **A node whose read fails but which still exists** (a reset that keeps the node) is reopened
  after 0.2/0.5/2/5 s. Before, it was lost until a real replug.
- **Hotplug stays cheap:** `IN_ATTRIB` on a node we already hold is a list lookup.
- **The `/dev` watch is held only while the CEC adapter is not open.** On the Pi, `/dev` gets
  roughly 10 inotify events per dongle reset. With the watch held permanently, the input
  thread woke **99 times in 15 s**. With no `/dev` watch, it woke **0 times in 12 s across 9
  resets**. An open adapter's removal is caught by POLLERR/POLLHUP on its fd instead. When the
  adapter is missing, we add the watch first and then check whether the node exists, so a node
  that appears in between is not missed.

## Verification

Desktop (`CARGO_TARGET_DIR=target/hardening`):
- `cargo test -p ember-input -p ember-sfx`: 28 + 13 tests (+1 doctest) pass. New tests:
  - **sfx:** mute with a stalled fake sink is released in under 100 ms; `set_muted` is bounded
    and reports release; a Play queued before a mute never reopens after release (50
    iterations); a stale release doesn't satisfy a newer mute; a stalled sink is closed on its
    own after ~750 ms; idle close by wall clock; `Released::wait` after drop doesn't hang.
  - **input:** the Active Source policy (start window, reconnect, reopen, key rate limit,
    explicit request, routing/standby, resend count); `source_update` and route-ancestor rules;
    `<Request Active Source>` gating; a CEC node in a temp dir that is missing, then created
    (opened at once via inotify), then failing (retried at 1 s, not spinning: under 15 loop
    iterations in ~2 s); an open adapter fd with POLLHUP is dropped and reopened on the timer
    without spinning.
- `cargo clippy -p ember-input -p ember-sfx --all-targets`: clean (the only warning is in
  ember-core). `cargo fmt` applied.
- `ember-sfx-test null`: `mute()` returned in ~2 µs, released after ~90 µs.

Pi (examples in `~/hardening`, built with
`TDIR=hardening DEST=hardening crates/ember-input/scripts/cross-build-examples.sh --copy …`). The
CEC and sfx tests ran in a window that polish freed for this; the Pi was handed back afterwards.
- **CEC:** `ember-input-dump --no-grab` claimed LA 4 (Playback Device 1), OSD 'Ember', with
  Allow RC Passthrough, on PA 1.1.0.0. `cec-ctl -M` showed the start announce:
  - the first `ACTIVE_SOURCE` got "Tx, Error, Max Retries" (the known bus clash after the
    claim);
  - the resend went out OK;
  - the TV's Give OSD Name and Give Device Power Status got single replies.

  On stop, the LA mask went back to 0x0000, as it was before the test. Nothing needed
  restoring.
- **sfx:** `ember-sfx-test ember_hdmi 3` played all sounds and the burst.
  - Muting mid-sound: `mute()` returned in about 1 µs, and the device was released after
    3.6 ms.
  - While sfx was muted, `aplay -D ember_hdmi` opened the device and played 1 s of silence.
  - While sfx held the device after unmuting, a second `aplay` got "Device or resource busy",
    as expected.
  - The device closed on its own after the idle period, and no ember-sfx process held
    `/dev/snd` afterwards.
- **Dongle:** `ember-input-dump --no-grab --no-cec` made 0 voluntary context switches in 12 s,
  across 9 USB resets. Pointed at a missing CEC path, so the `/dev` watch was held, it made 99
  in 15 s; that measurement led to the fix above. The final binary, in the "adapter open" case
  (no `/dev` watch), was not re-measured on the Pi, because `/dev/cec0` was back in the polish
  worker's hands by then. Its code path is the `--no-cec` one measured above, plus the CEC fd.
- **Not exercised on hardware:** an adapter error or removal, which would need a driver unbind
  on the shared Pi. It is covered by unit tests:
  - `cec_fd_error_closes_and_reopens_without_spinning`: an open fake adapter on a pipe with
    POLLHUP is dropped, reopened after 1 s, then quiet, in under 6 loop iterations;
  - `cec_node_hotplug_without_spinning`: a missing node, then created, then failing to open.
- The CEC claim test above ran on the build from **before** the last change, which holds the
  `/dev` watch only while the adapter is closed. The claim code itself did not change.

## Hands-on check for the owner (F9, needs the TV)

With ember-app running from a build that includes this change:
1. **TV power-on doesn't switch input:** switch the TV to another input, turn the TV off and
   on, and wait 10 s. The TV should stay on the other input. Before this change, it may have
   switched to Ember.
2. **The remote brings Ember back:** press an arrow on the air-mouse. The TV should switch to
   Ember within about 1 s.
3. **App restart switches as before:** restart ember-app with the TV on. The TV switches to
   Ember once.

## Files

- `crates/ember-sfx/src/lib.rs`: mute handshake API (`mute`, `unmute`, `Released`,
  `RELEASE_WAIT`, `set_muted -> bool`)
- `crates/ember-sfx/src/player.rs`: new; backend-independent thread logic plus tests
- `crates/ember-sfx/src/output.rs`: non-blocking ALSA `Sink`
- `crates/ember-sfx/examples/ember-sfx-test.rs`: handshake timing and a hold window
- `crates/ember-input/src/announce.rs`: new; Active Source policy plus tests
- `crates/ember-input/src/cec.rs`: uses `Announcer`; `user_activity`, `request_announce`
- `crates/ember-input/src/cec_proto.rs`: `source_update`, route-ancestor rule,
  `respond(id, active, frame)`
- `crates/ember-input/src/backend.rs`: wake flags, CEC error/reopen/hotplug, read-before-hotplug,
  device retry, stats for tests
- `crates/ember-input/src/lib.rs`: `Input::announce_active_source`, docs
- `crates/ember-input/scripts/cross-build-examples.sh`: `TDIR`/`DEST`
- `crates/ember-input/REPORT.md`: API lines updated
