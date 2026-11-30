//! `/dev/cec0` through the kernel CEC API: claim a Playback logical address, announce Active
//! Source and answer the TV's queries.
//!
//! **Where TV remote keys come from.** We set `CEC_LOG_ADDRS_FL_ALLOW_RC_PASSTHRU`, so the kernel
//! turns User Control Pressed/Released into keys on the `dw_hdmi` evdev node (rc-cec keymap),
//! and we read them there with the other remotes. The same messages are also queued to us as
//! follower, and `cec_proto::respond` ignores them, so each press arrives exactly once. Evdev wins
//! over decoding UI commands ourselves because rc-core already does press/release, autorepeat
//! and the "TV stopped sending Released" timeout, and all remotes then share one code path.
//!
//! When we claim Active Source, and whether we hold it, is decided by `crate::announce` (the
//! policy and its reasons are documented there). When to claim our logical address again after
//! a failed claim is decided by `crate::claim`.

use crate::announce::{Announcer, Due};
use crate::cec_proto::{self, Frame, Identity, PHYS_ADDR_INVALID};
use crate::claim::{Claim, Step};
use crate::sys::{self, CecEvent, CecLogAddrs, CecMsg};
use crate::volume::{self, Volume};
use crate::wake::{self, Wake};
use std::fs::OpenOptions;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

pub struct Cec {
    pub fd: OwnedFd,
    id: Identity,
    /// Logical addresses claimed; 0 while unconfigured (e.g. physical address still f.f.f.f
    /// because the boot-time EDID read failed; the kernel claims once the PA becomes valid).
    la_mask: u16,
    /// When to claim Active Source, and whether we hold it.
    announcer: Announcer,
    /// When to claim the logical address again.
    claim: Claim,
    /// The TV's last reported power state (`true`: on or turning on).
    display_power: Option<bool>,
    /// When to ask the TV for its power state, just to keep [`Cec::display_power`] current.
    power_query_at: Option<Instant>,
    /// `<Image View On>` retries after [`Cec::display_wake`].
    wake: Wake,
    /// Rate limit for volume keys sent to the audio system.
    volume_gate: volume::Gate,
    /// Whether an audio system (LA 5) acknowledges frames: `None` until we have sent it one.
    audio_system: Option<bool>,
    /// Its last `<Report Audio Status>`: volume 0..=100 and mute.
    audio_status: Option<(u8, bool)>,
    /// When to ask the audio system for its status (presence probe, level after a volume key).
    audio_query_at: Option<Instant>,
    /// "Volume while unready" was logged (once per unready spell).
    volume_unready_logged: bool,
}

/// After claiming, standby or wake, ask the TV for its power state this much later (transmits
/// straight after a claim fail here, and a TV takes seconds to change state).
const POWER_QUERY_DELAY: Duration = Duration::from_secs(5);
/// After TV traffic that hints at a power change, ask this much later.
const POWER_RECHECK: Duration = Duration::from_secs(2);
/// After volume keys, ask the audio system for its level this much later (it is logged, and
/// shown by the app if it wants).
const AUDIO_STATUS_DELAY: Duration = Duration::from_millis(600);
/// Logical addresses we send display commands to.
const LA_TV: u8 = 0;
const LA_AUDIO: u8 = 5;
/// Header of a frame from an unregistered device (no logical address) to the TV: the one frame
/// the kernel lets us send while unconfigured, e.g. while the display's hotplug is low.
const UNREGISTERED_TO_TV: u8 = 0xf0;

impl Cec {
    /// Open the adapter and claim a Playback address. `announce_at_start` announces Active
    /// Source once the claim succeeds (within `announce::START_WINDOW`); pass `false` when reopening
    /// after the adapter went away, which is a reconnect, not a start.
    pub fn open(path: &Path, osd_name: &str, announce_at_start: bool) -> io::Result<Cec> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)?;
        let fd: OwnedFd = file.into();
        set_mode(&fd)?;
        let mut cur: CecLogAddrs = sys::zeroed();
        // SAFETY: G_LOG_ADDRS fills a cec_log_addrs.
        unsafe { sys::ioctl(fd.as_fd(), sys::CEC_ADAP_G_LOG_ADDRS, &mut cur)? };
        if cur.num_log_addrs > 0 {
            // Logical addresses outlive the fd that set them (an earlier run, or cec-ctl), and
            // S_LOG_ADDRS refuses with EBUSY while configured: clear first.
            let mut clear: CecLogAddrs = sys::zeroed();
            // SAFETY: as above.
            unsafe { sys::ioctl(fd.as_fd(), sys::CEC_ADAP_S_LOG_ADDRS, &mut clear)? };
        }
        let mut las = log_addrs(osd_name);
        // On a non-blocking fd this returns at once; the claim result arrives as a STATE_CHANGE
        // event (and is checked by `claim`). Unconfiguring can still be in flight, so retry
        // EBUSY briefly.
        let mut tries = 0;
        loop {
            // SAFETY: as above.
            match unsafe { sys::ioctl(fd.as_fd(), sys::CEC_ADAP_S_LOG_ADDRS, &mut las) } {
                Err(e) if e.raw_os_error() == Some(libc::EBUSY) && tries < 20 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(25));
                }
                r => break r?,
            }
        }
        let mut pa: u16 = PHYS_ADDR_INVALID;
        // SAFETY: G_PHYS_ADDR fills a u16.
        unsafe { sys::ioctl(fd.as_fd(), sys::CEC_ADAP_G_PHYS_ADDR, &mut pa)? };
        let id = Identity {
            logical_addr: 0xf,
            phys_addr: pa,
            osd_name: osd_name.to_owned(),
        };
        let now = Instant::now();
        let mut claim = Claim::default();
        claim.issued(now);
        Ok(Cec {
            fd,
            id,
            la_mask: 0,
            announcer: Announcer::new(announce_at_start, now),
            claim,
            display_power: None,
            power_query_at: None,
            wake: Wake::default(),
            volume_gate: volume::Gate::default(),
            audio_system: None,
            audio_status: None,
            audio_query_at: None,
            volume_unready_logged: false,
        })
    }

    /// A `Cec` over any fd (e.g. a pipe), for backend tests of the error path.
    #[cfg(test)]
    pub fn fake(fd: OwnedFd) -> Cec {
        Cec {
            fd,
            id: Identity {
                logical_addr: 0xf,
                phys_addr: PHYS_ADDR_INVALID,
                osd_name: String::new(),
            },
            la_mask: 0,
            announcer: Announcer::new(false, Instant::now()),
            claim: Claim::default(),
            display_power: None,
            power_query_at: None,
            wake: Wake::default(),
            volume_gate: volume::Gate::default(),
            audio_system: None,
            audio_status: None,
            audio_query_at: None,
            volume_unready_logged: false,
        }
    }

    /// Handle POLLPRI: adapter state changes. Announces Active Source when we gain a logical
    /// address with a valid physical address only if a start announce is pending; an HDMI
    /// reconnect on its own does not announce (see the module docs).
    pub fn handle_events(&mut self) {
        loop {
            let mut ev: CecEvent = sys::zeroed();
            // SAFETY: DQEVENT fills a cec_event.
            if unsafe { sys::ioctl(self.fd.as_fd(), sys::CEC_DQEVENT, &mut ev) }.is_err() {
                return; // EAGAIN: queue empty
            }
            match ev.event {
                sys::CEC_EVENT_STATE_CHANGE => {
                    let (pa, mask) = ev.state_change();
                    let was_ready = self.ready();
                    // Each failed claim repeats the same state (e.g. while the bus is stuck):
                    // log changes only.
                    let changed = (pa, mask) != (self.id.phys_addr, self.la_mask);
                    self.id.phys_addr = pa;
                    self.la_mask = mask;
                    self.id.logical_addr = if mask == 0 {
                        0xf
                    } else {
                        mask.trailing_zeros() as u8
                    };
                    if changed {
                        eprintln!(
                            "ember-input: cec: physical address {}, logical address {}",
                            cec_proto::fmt_phys_addr(pa),
                            if mask == 0 {
                                "none".to_string()
                            } else {
                                self.id.logical_addr.to_string()
                            }
                        );
                    }
                    let now = Instant::now();
                    self.claim.state_change(pa != PHYS_ADDR_INVALID, mask, now);
                    if self.ready() != was_ready {
                        self.announcer.ready_changed(self.ready(), now);
                        if self.ready() {
                            self.power_query_at = Some(now + POWER_QUERY_DELAY);
                            // Probe for the soundbar (volume keys go to it, if it answers).
                            self.audio_query_at =
                                Some(now + POWER_QUERY_DELAY + AUDIO_STATUS_DELAY);
                        }
                    }
                }
                sys::CEC_EVENT_LOST_MSGS => eprintln!("ember-input: cec: receive queue overflowed"),
                _ => {}
            }
        }
    }

    /// Handle POLLIN: received messages and (non-blocking) transmit results.
    pub fn handle_messages(&mut self) {
        loop {
            let mut msg: CecMsg = sys::zeroed();
            // SAFETY: RECEIVE fills a cec_msg; timeout 0 with O_NONBLOCK returns EAGAIN when empty.
            if unsafe { sys::ioctl(self.fd.as_fd(), sys::CEC_RECEIVE, &mut msg) }.is_err() {
                return;
            }
            let len = (msg.len as usize).min(msg.msg.len());
            if msg.tx_status != 0 {
                // Result of one of our transmits.
                let failed = msg.tx_status & sys::CEC_TX_STATUS_OK == 0;
                let nack = msg.tx_status & sys::CEC_TX_STATUS_NACK != 0;
                let (ready, now) = (self.ready(), Instant::now());
                let to = msg.msg[0] & 0xf;
                let op = (len >= 2).then(|| msg.msg[1]);
                if to == LA_AUDIO && (!failed || nack) {
                    self.set_audio_system(!failed);
                }
                if to == LA_AUDIO && op == Some(cec_proto::USER_CONTROL_RELEASED) {
                    self.volume_gate.sent();
                }
                let handled = match op {
                    Some(cec_proto::ACTIVE_SOURCE) => self.announcer.tx_result(!failed, ready, now),
                    Some(cec_proto::GIVE_DEVICE_POWER_STATUS) => {
                        self.announcer.power_query_tx(!failed, ready, now)
                    }
                    // No audio system on the bus: nothing to put in standby, no volume to change
                    // (logged once by set_audio_system).
                    Some(
                        cec_proto::STANDBY
                        | cec_proto::USER_CONTROL_PRESSED
                        | cec_proto::USER_CONTROL_RELEASED
                        | cec_proto::GIVE_AUDIO_STATUS,
                    ) if to == LA_AUDIO && nack => true,
                    Some(cec_proto::IMAGE_VIEW_ON) if to == LA_TV => {
                        if !failed {
                            if let Some(n) = self.wake.done() {
                                eprintln!(
                                    "ember-input: cec: TV acknowledged <Image View On> (attempt {n})"
                                );
                            }
                        }
                        // Retried by `wake`; its attempts are logged there.
                        self.wake.active() || !failed
                    }
                    // Waking it, or a volume key: the outcome is logged elsewhere.
                    Some(cec_proto::USER_CONTROL_PRESSED | cec_proto::USER_CONTROL_RELEASED)
                        if to == LA_TV =>
                    {
                        true
                    }
                    _ => false,
                };
                if failed && !handled {
                    eprintln!(
                        "ember-input: cec: transmit {:02x?} failed ({:#x})",
                        &msg.msg[..len],
                        msg.tx_status
                    );
                }
                continue;
            }
            if !self.ready() {
                continue;
            }
            if let Some(frame) = Frame::parse(&msg.msg[..len]) {
                self.display_update(&frame);
                if frame.initiator == LA_AUDIO {
                    self.set_audio_system(true);
                    if let Some(st) = cec_proto::audio_status(&frame) {
                        if self.audio_status != Some(st) {
                            eprintln!(
                                "ember-input: cec: audio system volume {}{}",
                                st.0,
                                if st.1 { " (muted)" } else { "" }
                            );
                        }
                        self.audio_status = Some(st);
                    }
                }
                let was_active = self.announcer.is_active();
                self.announcer
                    .source_update(cec_proto::source_update(&self.id, &frame));
                if was_active && !self.announcer.is_active() {
                    eprintln!("ember-input: cec: no longer the active source");
                }
                for reply in cec_proto::respond(&self.id, self.announcer.is_active(), &frame) {
                    self.transmit(&reply);
                }
            }
        }
    }

    /// What a received frame says about the TV's power state.
    fn display_update(&mut self, frame: &Frame) {
        if frame.initiator != LA_TV {
            return;
        }
        let on = match (frame.opcode, frame.operands.first()) {
            // 0 on, 1 standby, 2 in transition standby -> on, 3 on -> standby.
            (Some(cec_proto::REPORT_POWER_STATUS), Some(&st)) => st == 0 || st == 2,
            (Some(cec_proto::STANDBY), _) => false,
            // What a TV broadcasts when it powers on (e.g. with its own remote): ask soon.
            (
                Some(
                    cec_proto::REPORT_PHYSICAL_ADDR
                    | cec_proto::REQUEST_ACTIVE_SOURCE
                    | cec_proto::SET_STREAM_PATH
                    | cec_proto::ROUTING_CHANGE,
                ),
                _,
            ) => {
                let at = Instant::now() + POWER_RECHECK;
                if self.power_query_at.is_none_or(|t| t > at) {
                    self.power_query_at = Some(at);
                }
                return;
            }
            _ => return,
        };
        self.display_power = Some(on);
        if on {
            if let Some(n) = self.wake.done() {
                eprintln!("ember-input: cec: TV reports it is on (wake attempt {n})");
            }
        }
        if frame.opcode == Some(cec_proto::REPORT_POWER_STATUS)
            && self.announcer.power_status(on, Instant::now()) == Some(false)
        {
            eprintln!("ember-input: cec: TV is in standby; not announcing Active Source");
        }
    }

    /// When [`Cec::tick`] next has work; the poll loop sleeps until then.
    pub fn deadline(&self) -> Option<Instant> {
        [
            self.announcer.deadline(),
            self.claim.deadline(),
            self.power_query_at,
            self.wake.deadline(),
            self.audio_query_at,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Run due timers: re-claim, Active Source, power queries.
    pub fn tick(&mut self, now: Instant) {
        if self.claim.deadline().is_some_and(|t| t <= now) {
            let (pa_valid, mask) = self.query_state();
            if self.claim.poll(pa_valid, mask, now) == Step::Reclaim {
                self.reclaim(now);
            }
        }
        // Before the announcer: <Image View On> first, then <Active Source>.
        match self.wake.take_due(now) {
            wake::Step::Send(n) => self.send_wake(n),
            wake::Step::GaveUp(n) if self.ready() => eprintln!(
                "ember-input: cec: TV did not acknowledge <Image View On> after {n} attempts; \
                 it does not listen to HDMI-CEC in standby (check its CEC / standby setting)"
            ),
            wake::Step::GaveUp(n) => eprintln!(
                "ember-input: cec: display wake: gave up after {n} attempts without a logical \
                 address (the CEC bus is unusable: a device on the HDMI chain may hold the line)"
            ),
            wake::Step::Nothing => {}
        }
        match self.announcer.take_due(self.ready(), now) {
            Due::Announce => self.transmit(&cec_proto::active_source(&self.id)),
            Due::QueryPower => self.query_power(),
            Due::NoPowerReply => eprintln!(
                "ember-input: cec: TV did not report its power state; not announcing Active Source"
            ),
            Due::Nothing => {}
        }
        if self.power_query_at.is_some_and(|t| t <= now) {
            self.power_query_at = None;
            if self.ready() {
                self.query_power();
            }
        }
        if self.audio_query_at.is_some_and(|t| t <= now) {
            self.audio_query_at = None;
            if self.ready() {
                self.transmit(&[self.header(LA_AUDIO), cec_proto::GIVE_AUDIO_STATUS]);
            }
        }
    }

    /// Whether an audio system answers on the bus (`None`: not known yet). `Some(false)` while
    /// we have no logical address: nothing can be sent to it then.
    pub fn audio_system(&self) -> Option<bool> {
        if !self.ready() {
            return Some(false);
        }
        self.audio_system
    }

    /// The audio system's last reported volume (0..=100) and mute state.
    pub fn audio_status(&self) -> Option<(u8, bool)> {
        self.audio_status
    }

    /// A volume key: `<User Control Pressed>` + `<User Control Released>` to the audio system,
    /// rate limited (see `volume`). Sent even while the audio system is believed absent: that
    /// doubles as the probe that notices it came back.
    pub fn volume(&mut self, v: Volume, now: Instant) {
        if !self.ready() {
            if !self.volume_unready_logged {
                self.volume_unready_logged = true;
                eprintln!("ember-input: cec: volume: no logical address; not sent (logged once)");
            }
            return;
        }
        self.volume_unready_logged = false;
        if !self.volume_gate.allow(v, now) {
            return;
        }
        let h = self.header(LA_AUDIO);
        self.transmit(&[h, cec_proto::USER_CONTROL_PRESSED, v.ui_code()]);
        self.transmit(&[h, cec_proto::USER_CONTROL_RELEASED]);
        self.audio_query_at = Some(now + AUDIO_STATUS_DELAY);
    }

    fn set_audio_system(&mut self, present: bool) {
        if self.audio_system != Some(present) {
            eprintln!(
                "ember-input: cec: audio system (LA 5) {}",
                if present {
                    "answers: volume keys go to it"
                } else {
                    "does not answer"
                }
            );
            self.audio_system = Some(present);
        }
    }

    /// One wake attempt: `<Image View On>` to the TV, from our address or, while we have none
    /// (the display's hotplug is low in deep standby), as an unregistered device. The first
    /// attempt also wakes the audio system, and every second one adds `<User Control Pressed>`
    /// "Power On Function" (idempotent, unlike Power Toggle) for TVs that ignore Image View On.
    fn send_wake(&mut self, n: u32) {
        if !self.ready() {
            if n == 1 {
                eprintln!("ember-input: cec: display wake without a logical address: sending as unregistered");
            }
            self.transmit_quiet(&[UNREGISTERED_TO_TV, cec_proto::IMAGE_VIEW_ON], n == 1);
            return;
        }
        let tv = self.header(LA_TV);
        self.transmit_quiet(&[tv, cec_proto::IMAGE_VIEW_ON], n == 1);
        if n == 1 {
            let a = self.header(LA_AUDIO);
            self.transmit(&[
                a,
                cec_proto::USER_CONTROL_PRESSED,
                cec_proto::UI_POWER_ON_FUNCTION,
            ]);
            self.transmit(&[a, cec_proto::USER_CONTROL_RELEASED]);
        }
        if n.is_multiple_of(2) {
            self.transmit_quiet(
                &[
                    tv,
                    cec_proto::USER_CONTROL_PRESSED,
                    cec_proto::UI_POWER_ON_FUNCTION,
                ],
                n == 2,
            );
            self.transmit_quiet(&[tv, cec_proto::USER_CONTROL_RELEASED], n == 2);
        }
    }

    fn header(&self, to: u8) -> u8 {
        (self.id.logical_addr << 4) | to
    }

    /// The TV's last reported power state: `Some(true)` on (or turning on), `Some(false)` in
    /// standby (or turning off), `None` before it has answered.
    pub fn display_power(&self) -> Option<bool> {
        self.display_power
    }

    /// Put the TV and the audio system in standby (directed, so other sources stay on), and stop
    /// announcing on our own until a key or [`Cec::display_wake`].
    pub fn display_standby(&mut self, now: Instant) {
        if !self.ready() {
            eprintln!("ember-input: cec: display standby: no logical address; ignored");
            return;
        }
        eprintln!("ember-input: cec: display standby");
        self.wake.done();
        self.announcer.suppress();
        for to in [LA_TV, LA_AUDIO] {
            self.transmit(&[(self.id.logical_addr << 4) | to, cec_proto::STANDBY]);
        }
        self.power_query_at = Some(now + POWER_QUERY_DELAY);
    }

    /// Turn the TV on (`<Image View On>`) and switch it to us (`<Active Source>`, which the
    /// audio system follows too).
    /// `<Image View On>` is repeated until the TV acknowledges it (see `wake`); the first goes
    /// out on the next [`Cec::tick`], which the backend runs right after this.
    pub fn display_wake(&mut self, now: Instant) {
        eprintln!(
            "ember-input: cec: display wake{}",
            if self.ready() {
                ""
            } else {
                " (no logical address yet)"
            }
        );
        self.wake.start(now);
        self.announcer.wake(self.ready(), now);
        self.power_query_at = Some(now + POWER_QUERY_DELAY);
    }

    /// Ask the TV for its power state now (`<Give Device Power Status>`, a query that changes
    /// nothing); the answer updates [`crate::Input::display_power`]. Ignored while no logical
    /// address is claimed (asked once one is).
    pub fn query_display_power(&mut self, now: Instant) {
        if self.power_query_at.is_none_or(|t| t > now) {
            self.power_query_at = Some(now);
        }
    }

    /// A key arrived on one of our remotes (see `announce` for what that triggers).
    pub fn user_activity(&mut self, now: Instant) {
        let ready = self.ready();
        self.announcer.user_activity(ready, now);
    }

    /// The app asked to be shown.
    pub fn request_announce(&mut self, now: Instant) {
        let ready = self.ready();
        self.announcer.request(ready, now);
    }

    fn query_power(&self) {
        self.transmit(&[
            (self.id.logical_addr << 4) | LA_TV,
            cec_proto::GIVE_DEVICE_POWER_STATUS,
        ]);
    }

    /// The adapter's physical address validity and logical address mask, asked from the kernel
    /// (events can be coalesced or still queued).
    fn query_state(&self) -> (bool, u16) {
        let mut las: CecLogAddrs = sys::zeroed();
        let mut pa: u16 = PHYS_ADDR_INVALID;
        // SAFETY: G_LOG_ADDRS fills a cec_log_addrs; G_PHYS_ADDR fills a u16.
        let ok = unsafe {
            sys::ioctl(self.fd.as_fd(), sys::CEC_ADAP_G_LOG_ADDRS, &mut las).is_ok()
                && sys::ioctl(self.fd.as_fd(), sys::CEC_ADAP_G_PHYS_ADDR, &mut pa).is_ok()
        };
        if !ok {
            // Treat as "nothing to claim"; an adapter that is gone shows up as POLLERR.
            return (false, 0);
        }
        (pa != PHYS_ADDR_INVALID, las.log_addr_mask)
    }

    /// Clear and re-issue our logical address configuration (the kernel never retries a failed
    /// claim by itself).
    fn reclaim(&mut self, now: Instant) {
        let n = self.claim.attempts();
        if n <= 5 || n.is_multiple_of(10) {
            eprintln!(
                "ember-input: cec: no logical address claimed; claiming again (attempt {n}, \
                 next in {}s if this fails)",
                self.claim.backoff().as_secs()
            );
        }
        let mut clear: CecLogAddrs = sys::zeroed();
        let mut las = log_addrs(&self.id.osd_name);
        // SAFETY: S_LOG_ADDRS reads and updates a cec_log_addrs.
        let r = unsafe {
            sys::ioctl(self.fd.as_fd(), sys::CEC_ADAP_S_LOG_ADDRS, &mut clear)
                .and_then(|()| sys::ioctl(self.fd.as_fd(), sys::CEC_ADAP_S_LOG_ADDRS, &mut las))
        };
        match r {
            Ok(()) => self.claim.issued(now),
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) => self.claim.busy(now),
            Err(e) => {
                eprintln!("ember-input: cec: claim: {e}");
                self.claim.failed(now);
            }
        }
    }

    fn ready(&self) -> bool {
        self.la_mask != 0 && self.id.phys_addr != PHYS_ADDR_INVALID
    }

    fn transmit(&self, bytes: &[u8]) {
        self.transmit_quiet(bytes, true);
    }

    /// Transmit; a refused transmit is logged only if `log`.
    fn transmit_quiet(&self, bytes: &[u8], log: bool) {
        let mut msg: CecMsg = sys::zeroed();
        let n = bytes.len().min(msg.msg.len());
        msg.msg[..n].copy_from_slice(&bytes[..n]);
        msg.len = n as u32;
        // SAFETY: TRANSMIT reads and updates a cec_msg.
        if let Err(e) = unsafe { sys::ioctl(self.fd.as_fd(), sys::CEC_TRANSMIT, &mut msg) } {
            if log {
                eprintln!("ember-input: cec: transmit {bytes:02x?}: {e}");
            }
        }
    }
}

impl Drop for Cec {
    fn drop(&mut self) {
        // Give up our logical address so nobody keeps routing to a dead app (and the next start
        // doesn't need to clear it).
        let mut clear: CecLogAddrs = sys::zeroed();
        // SAFETY: as in open().
        let _ = unsafe { sys::ioctl(self.fd.as_fd(), sys::CEC_ADAP_S_LOG_ADDRS, &mut clear) };
    }
}

/// Initiator plus follower, so directed queries come to us. Exclusive follower if possible, so a
/// stray `cec-follower` can't answer as well; plain follower if one already holds it.
fn set_mode(fd: &OwnedFd) -> io::Result<()> {
    let mut mode = sys::CEC_MODE_INITIATOR | sys::CEC_MODE_EXCL_FOLLOWER;
    // SAFETY: S_MODE reads a u32.
    match unsafe { sys::ioctl(fd.as_fd(), sys::CEC_S_MODE, &mut mode) } {
        Err(e) if e.raw_os_error() == Some(libc::EBUSY) => {
            eprintln!("ember-input: cec: another exclusive follower is running; sharing");
            let mut mode = sys::CEC_MODE_INITIATOR | sys::CEC_MODE_FOLLOWER;
            // SAFETY: as above.
            unsafe { sys::ioctl(fd.as_fd(), sys::CEC_S_MODE, &mut mode) }
        }
        r => r,
    }
}

/// One Playback logical address, CEC 1.4, with our OSD name and vendor ID so the kernel can
/// answer the core queries itself.
fn log_addrs(osd_name: &str) -> CecLogAddrs {
    let mut las: CecLogAddrs = sys::zeroed();
    las.cec_version = cec_proto::VERSION_1_4;
    las.num_log_addrs = 1;
    las.vendor_id = cec_proto::VENDOR_ID;
    las.flags = sys::CEC_LOG_ADDRS_FL_ALLOW_RC_PASSTHRU;
    let name = osd_name.as_bytes();
    let n = name.len().min(cec_proto::OSD_NAME_MAX);
    las.osd_name[..n].copy_from_slice(&name[..n]);
    las.primary_device_type[0] = cec_proto::DEVTYPE_PLAYBACK;
    las.log_addr_type[0] = sys::CEC_LOG_ADDR_TYPE_PLAYBACK;
    las.all_device_types[0] = sys::CEC_OP_ALL_DEVTYPE_PLAYBACK;
    las
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_addrs_layout() {
        let las = log_addrs("Ember");
        assert_eq!(&las.osd_name[..6], b"Ember\0");
        assert_eq!(las.num_log_addrs, 1);
        assert_eq!(las.log_addr_type[0], 3); // CEC_LOG_ADDR_TYPE_PLAYBACK (2 is Tuner)
        assert_eq!(las.flags & sys::CEC_LOG_ADDRS_FL_ALLOW_RC_PASSTHRU, 2);
        // OSD name keeps its NUL terminator even when too long.
        let long = log_addrs("0123456789abcdefghij");
        assert_eq!(long.osd_name[14], 0);
    }
}
