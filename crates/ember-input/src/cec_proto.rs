//! HDMI-CEC message parsing and replies, independent of the kernel API so it can be unit-tested.
//!
//! A CEC frame is `[initiator << 4 | destination, opcode, operands...]`; destination 0xF is
//! broadcast. We act as a Playback device that is always on and always the active source.

/// Logical address used as destination for broadcasts (and initiator for unregistered devices).
pub const BROADCAST: u8 = 0xf;

pub const FEATURE_ABORT: u8 = 0x00;
pub const IMAGE_VIEW_ON: u8 = 0x04;
pub const STANDBY: u8 = 0x36;
pub const USER_CONTROL_PRESSED: u8 = 0x44;
pub const USER_CONTROL_RELEASED: u8 = 0x45;
pub const GIVE_OSD_NAME: u8 = 0x46;
pub const SET_OSD_NAME: u8 = 0x47;
pub const ROUTING_CHANGE: u8 = 0x80;
pub const ROUTING_INFORMATION: u8 = 0x81;
pub const ACTIVE_SOURCE: u8 = 0x82;
pub const GIVE_PHYSICAL_ADDR: u8 = 0x83;
pub const REPORT_PHYSICAL_ADDR: u8 = 0x84;
pub const REQUEST_ACTIVE_SOURCE: u8 = 0x85;
pub const SET_STREAM_PATH: u8 = 0x86;
pub const DEVICE_VENDOR_ID: u8 = 0x87;
pub const GIVE_DEVICE_VENDOR_ID: u8 = 0x8c;
pub const MENU_REQUEST: u8 = 0x8d;
pub const MENU_STATUS: u8 = 0x8e;
pub const GIVE_DEVICE_POWER_STATUS: u8 = 0x8f;
pub const REPORT_POWER_STATUS: u8 = 0x90;
pub const SET_MENU_LANGUAGE: u8 = 0x32;
pub const CEC_VERSION: u8 = 0x9e;
pub const GET_CEC_VERSION: u8 = 0x9f;
pub const INACTIVE_SOURCE: u8 = 0x9d;
pub const GIVE_AUDIO_STATUS: u8 = 0x71;
pub const REPORT_AUDIO_STATUS: u8 = 0x7a;
pub const SET_SYSTEM_AUDIO_MODE: u8 = 0x72;
pub const SYSTEM_AUDIO_MODE_STATUS: u8 = 0x7e;

/// `<User Control Pressed>` operands (CEC 1.4 table 27).
pub const UI_POWER: u8 = 0x40;
pub const UI_VOLUME_UP: u8 = 0x41;
pub const UI_VOLUME_DOWN: u8 = 0x42;
pub const UI_MUTE: u8 = 0x43;
pub const UI_POWER_ON_FUNCTION: u8 = 0x6d;
pub const ABORT: u8 = 0xff;

/// CEC "Primary Device Type" operand for a playback device.
pub const DEVTYPE_PLAYBACK: u8 = 4;
/// CEC version operand: 1.4. (2.0 would oblige us to answer Give Features as well.)
pub const VERSION_1_4: u8 = 5;
/// HDMI Licensing's OUI, the neutral ID `cec-ctl` also uses. Some TVs refuse to route keys to a
/// device that won't name a vendor, and we have no OUI of our own.
pub const VENDOR_ID: u32 = 0x000c03;
/// Physical address meaning "unknown" (no EDID read yet).
pub const PHYS_ADDR_INVALID: u16 = 0xffff;
/// Longest OSD name the protocol carries.
pub const OSD_NAME_MAX: usize = 14;

const ABORT_UNRECOGNIZED: u8 = 0;
const ABORT_REFUSED: u8 = 4;

/// Who we are on the bus right now.
#[derive(Clone, Debug)]
pub struct Identity {
    pub logical_addr: u8,
    pub phys_addr: u16,
    pub osd_name: String,
}

/// A received frame, split into its fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    pub initiator: u8,
    pub destination: u8,
    /// `None` for a polling message (header byte only).
    pub opcode: Option<u8>,
    pub operands: &'a [u8],
}

impl<'a> Frame<'a> {
    pub fn parse(bytes: &'a [u8]) -> Option<Frame<'a>> {
        let (&hdr, rest) = bytes.split_first()?;
        let (opcode, operands) = match rest.split_first() {
            Some((&op, ops)) => (Some(op), ops),
            None => (None, &[][..]),
        };
        Some(Frame {
            initiator: hdr >> 4,
            destination: hdr & 0xf,
            opcode,
            operands,
        })
    }

    pub fn is_broadcast(&self) -> bool {
        self.destination == BROADCAST
    }
}

fn directed(id: &Identity, to: u8, opcode: u8, operands: &[u8]) -> Vec<u8> {
    let mut m = vec![(id.logical_addr << 4) | (to & 0xf), opcode];
    m.extend_from_slice(operands);
    m
}

fn broadcast(id: &Identity, opcode: u8, operands: &[u8]) -> Vec<u8> {
    directed(id, BROADCAST, opcode, operands)
}

/// `<Active Source>`: tells the TV (and the soundbar in between) to route its remote to us.
pub fn active_source(id: &Identity) -> Vec<u8> {
    broadcast(id, ACTIVE_SOURCE, &id.phys_addr.to_be_bytes())
}

/// The new route a Set Stream Path / Routing Change / Routing Information carries: the path
/// comes first in all of them except Routing Change, which carries old then new.
fn new_route(op: u8, ops: &[u8]) -> Option<u16> {
    let new = match op {
        ROUTING_CHANGE => ops.get(2..4),
        SET_STREAM_PATH | ROUTING_INFORMATION => ops.get(0..2),
        _ => None,
    };
    match new {
        Some(&[hi, lo]) => Some(u16::from_be_bytes([hi, lo])),
        _ => None,
    }
}

/// Whether `route` leads to `ours`: equal, or an ancestor (a switch or soundbar on our branch,
/// e.g. 1.0.0.0 for 1.1.0.0), which will pass the route on down to us.
fn route_reaches(route: u16, ours: u16) -> bool {
    if route == ours {
        return true;
    }
    // Significant nibbles of `route`, from the top; the rest must be zero.
    let depth = (0..4)
        .take_while(|i| (route >> (12 - 4 * i)) & 0xf != 0)
        .count();
    if depth == 4 || route & (0xffff >> (4 * depth)) != 0 {
        return false;
    }
    let mask = !(0xffffu16 >> (4 * depth));
    depth > 0 && route & mask == ours & mask
}

/// How a received frame changes whether we are the active source: `Some(false)` when another
/// device took over or the TV went to standby, `Some(true)` when the TV selected us, `None` when
/// it says nothing about us. (Our own successful `<Active Source>` also makes us active; the
/// caller sees that as a transmit result.)
pub fn source_update(id: &Identity, frame: &Frame) -> Option<bool> {
    let op = frame.opcode?;
    let ops = frame.operands;
    match op {
        ACTIVE_SOURCE if frame.initiator != id.logical_addr => match ops.get(0..2) {
            Some(&[hi, lo]) if u16::from_be_bytes([hi, lo]) != id.phys_addr => Some(false),
            _ => None,
        },
        STANDBY => Some(false),
        SET_STREAM_PATH => new_route(op, ops).map(|r| r == id.phys_addr),
        ROUTING_CHANGE | ROUTING_INFORMATION => match new_route(op, ops) {
            Some(r) if !route_reaches(r, id.phys_addr) => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// The replies (zero or more frames) we owe for one received frame. `active` says whether we
/// are the active source right now: `<Request Active Source>` (which TVs broadcast when they
/// power on) is answered only then, so a TV turned on for something else isn't pulled to us.
///
/// The kernel answers Give Physical Address, Give Device Vendor ID, Get CEC Version and (with an
/// OSD name configured) Give OSD Name itself and does not forward them in follower mode, but we
/// answer them here too in case a kernel version passes them on; they never reach us twice.
/// User Control Pressed/Released are ignored: the kernel's rc-cec keymap turns them into evdev
/// keys (see `cec.rs`), so reading them here as well would double every TV remote key.
pub fn respond(id: &Identity, active: bool, frame: &Frame) -> Vec<Vec<u8>> {
    let Some(op) = frame.opcode else {
        return Vec::new();
    };
    let from = frame.initiator;
    let ops = frame.operands;
    let reply = match op {
        GIVE_PHYSICAL_ADDR => {
            let [hi, lo] = id.phys_addr.to_be_bytes();
            broadcast(id, REPORT_PHYSICAL_ADDR, &[hi, lo, DEVTYPE_PLAYBACK])
        }
        GIVE_OSD_NAME => {
            let name = id.osd_name.as_bytes();
            directed(
                id,
                from,
                SET_OSD_NAME,
                &name[..name.len().min(OSD_NAME_MAX)],
            )
        }
        GIVE_DEVICE_VENDOR_ID => broadcast(id, DEVICE_VENDOR_ID, &VENDOR_ID.to_be_bytes()[1..]),
        GET_CEC_VERSION => directed(id, from, CEC_VERSION, &[VERSION_1_4]),
        // Always "activated": the app takes every key the TV forwards.
        MENU_REQUEST => directed(id, from, MENU_STATUS, &[0]),
        // Always "on": the appliance has no standby of its own.
        GIVE_DEVICE_POWER_STATUS => directed(id, from, REPORT_POWER_STATUS, &[0]),
        REQUEST_ACTIVE_SOURCE if active => active_source(id),
        // The TV (or a switch on our branch) explicitly routes to us: confirm.
        SET_STREAM_PATH | ROUTING_CHANGE | ROUTING_INFORMATION => match new_route(op, ops) {
            Some(r) if r == id.phys_addr => active_source(id),
            _ => return Vec::new(),
        },
        ABORT if !frame.is_broadcast() => directed(id, from, FEATURE_ABORT, &[op, ABORT_REFUSED]),
        _ if !frame.is_broadcast() && !needs_no_abort(op) => {
            directed(id, from, FEATURE_ABORT, &[op, ABORT_UNRECOGNIZED])
        }
        _ => return Vec::new(),
    };
    vec![reply]
}

/// Directed messages we deliberately ignore without a Feature Abort: replies to queries,
/// remote keys (handled by rc-cec), and notifications that need no answer.
fn needs_no_abort(op: u8) -> bool {
    matches!(
        op,
        FEATURE_ABORT
            | USER_CONTROL_PRESSED
            | USER_CONTROL_RELEASED
            | STANDBY
            | SET_OSD_NAME
            | REPORT_PHYSICAL_ADDR
            | REPORT_POWER_STATUS
            | DEVICE_VENDOR_ID
            | CEC_VERSION
            | MENU_STATUS
            | ACTIVE_SOURCE
            | INACTIVE_SOURCE
            | SET_MENU_LANGUAGE
            | IMAGE_VIEW_ON
            | REPORT_AUDIO_STATUS
            | SET_SYSTEM_AUDIO_MODE
            | SYSTEM_AUDIO_MODE_STATUS
    )
}

/// `<Report Audio Status>` operand: `(volume 0..=100, muted)`; `None` for "unknown" (0x7f) or a
/// short frame.
pub fn audio_status(frame: &Frame) -> Option<(u8, bool)> {
    if frame.opcode != Some(REPORT_AUDIO_STATUS) {
        return None;
    }
    let b = *frame.operands.first()?;
    let vol = b & 0x7f;
    (vol <= 100).then_some((vol, b & 0x80 != 0))
}

/// Format a physical address the way HDMI documents do (`1.1.0.0`).
pub fn fmt_phys_addr(pa: u16) -> String {
    format!(
        "{:x}.{:x}.{:x}.{:x}",
        pa >> 12,
        (pa >> 8) & 0xf,
        (pa >> 4) & 0xf,
        pa & 0xf
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me() -> Identity {
        Identity {
            logical_addr: 4,
            phys_addr: 0x1100,
            osd_name: "Ember".into(),
        }
    }

    fn reply(bytes: &[u8]) -> Vec<Vec<u8>> {
        respond(&me(), false, &Frame::parse(bytes).unwrap())
    }

    fn update(bytes: &[u8]) -> Option<bool> {
        source_update(&me(), &Frame::parse(bytes).unwrap())
    }

    #[test]
    fn parse_frames() {
        let f = Frame::parse(&[0x04, 0x8f]).unwrap();
        assert_eq!((f.initiator, f.destination, f.opcode), (0, 4, Some(0x8f)));
        assert!(f.operands.is_empty());
        let poll = Frame::parse(&[0x44]).unwrap();
        assert_eq!(poll.opcode, None);
        assert!(Frame::parse(&[]).is_none());
        assert!(Frame::parse(&[0x0f, 0x85]).unwrap().is_broadcast());
    }

    #[test]
    fn standard_queries() {
        assert_eq!(
            reply(&[0x04, GIVE_PHYSICAL_ADDR]),
            vec![vec![0x4f, 0x84, 0x11, 0x00, 4]]
        );
        assert_eq!(
            reply(&[0x04, GIVE_OSD_NAME]),
            vec![b"\x40\x47Ember".to_vec()]
        );
        assert_eq!(
            reply(&[0x04, GIVE_DEVICE_VENDOR_ID]),
            vec![vec![0x4f, 0x87, 0x00, 0x0c, 0x03]]
        );
        assert_eq!(reply(&[0x04, MENU_REQUEST, 2]), vec![vec![0x40, 0x8e, 0]]);
        assert_eq!(
            reply(&[0x04, GIVE_DEVICE_POWER_STATUS]),
            vec![vec![0x40, 0x90, 0]]
        );
        assert_eq!(reply(&[0x04, GET_CEC_VERSION]), vec![vec![0x40, 0x9e, 5]]);
        // Reply goes back to whoever asked, e.g. the soundbar (audio system, LA 5).
        assert_eq!(reply(&[0x54, GIVE_OSD_NAME])[0][0], 0x45);
    }

    #[test]
    fn active_source_claims() {
        let ours = vec![vec![0x4f, 0x82, 0x11, 0x00]];
        // Request Active Source is answered only while we are the active source.
        assert!(reply(&[0x0f, REQUEST_ACTIVE_SOURCE]).is_empty());
        let req = Frame::parse(&[0x0f, REQUEST_ACTIVE_SOURCE]).unwrap();
        assert_eq!(respond(&me(), true, &req), ours);
        assert_eq!(reply(&[0x0f, SET_STREAM_PATH, 0x11, 0x00]), ours);
        assert_eq!(reply(&[0x0f, ROUTING_CHANGE, 0x20, 0x00, 0x11, 0x00]), ours);
        assert!(reply(&[0x0f, SET_STREAM_PATH, 0x20, 0x00]).is_empty());
        assert!(
            reply(&[0x0f, SET_STREAM_PATH, 0x11]).is_empty(),
            "truncated operand"
        );
        assert_eq!(active_source(&me()), ours[0]);
    }

    #[test]
    fn source_tracking() {
        // Another device announces itself (the TV's tuner at 0.0.0.0, LA 0).
        assert_eq!(update(&[0x0f, ACTIVE_SOURCE, 0x00, 0x00]), Some(false));
        assert_eq!(update(&[0x8f, ACTIVE_SOURCE, 0x12, 0x00]), Some(false));
        // Our own PA echoed back changes nothing; truncated frames neither.
        assert_eq!(update(&[0x0f, ACTIVE_SOURCE, 0x11, 0x00]), None);
        assert_eq!(update(&[0x0f, ACTIVE_SOURCE, 0x12]), None);
        assert_eq!(update(&[0x0f, STANDBY]), Some(false));
        assert_eq!(update(&[0x04, STANDBY]), Some(false));
        assert_eq!(update(&[0x0f, SET_STREAM_PATH, 0x11, 0x00]), Some(true));
        assert_eq!(update(&[0x0f, SET_STREAM_PATH, 0x20, 0x00]), Some(false));
        // Routing to a switch on our branch (1.0.0.0) is not routing away.
        assert_eq!(
            update(&[0x0f, ROUTING_CHANGE, 0x20, 0x00, 0x10, 0x00]),
            None
        );
        assert_eq!(
            update(&[0x0f, ROUTING_CHANGE, 0x11, 0x00, 0x12, 0x00]),
            Some(false)
        );
        assert_eq!(
            update(&[0x5f, ROUTING_INFORMATION, 0x13, 0x00]),
            Some(false)
        );
        assert_eq!(update(&[0x5f, ROUTING_INFORMATION, 0x11, 0x00]), None);
        assert_eq!(update(&[0x0f, GIVE_OSD_NAME]), None);
        assert_eq!(update(&[0x0f]), None);
    }

    #[test]
    fn routes() {
        assert!(route_reaches(0x1100, 0x1100));
        assert!(route_reaches(0x1000, 0x1100));
        assert!(route_reaches(0x1000, 0x1234));
        assert!(route_reaches(0x1200, 0x1230));
        assert!(!route_reaches(0x0000, 0x1100), "the TV itself");
        assert!(!route_reaches(0x2000, 0x1100));
        assert!(!route_reaches(0x1200, 0x1100));
        assert!(!route_reaches(0x1110, 0x1100), "below us");
        assert!(!route_reaches(0x1010, 0x1100), "malformed");
    }

    #[test]
    fn feature_abort_rules() {
        // Unknown directed opcode (a vendor command) -> Feature Abort "unrecognized".
        assert_eq!(reply(&[0x04, 0x89, 1, 2]), vec![vec![0x40, 0x00, 0x89, 0]]);
        assert_eq!(reply(&[0x04, ABORT]), vec![vec![0x40, 0x00, 0xff, 4]]);
        // Never abort broadcasts, remote keys, or a Feature Abort itself.
        assert!(reply(&[0x0f, 0x89]).is_empty());
        assert!(reply(&[0x04, USER_CONTROL_PRESSED, 0x01]).is_empty());
        assert!(reply(&[0x04, USER_CONTROL_RELEASED]).is_empty());
        assert!(reply(&[0x04, FEATURE_ABORT, 0x46, 0]).is_empty());
        assert!(reply(&[0x04, STANDBY]).is_empty());
        assert!(reply(&[0x04]).is_empty(), "poll");
    }

    #[test]
    fn long_osd_name_truncated() {
        let id = Identity {
            osd_name: "A very long device name".into(),
            ..me()
        };
        let r = respond(&id, false, &Frame::parse(&[0x04, GIVE_OSD_NAME]).unwrap());
        assert_eq!(r[0].len(), 2 + OSD_NAME_MAX);
    }

    #[test]
    fn phys_addr_format() {
        assert_eq!(fmt_phys_addr(0x1100), "1.1.0.0");
        assert_eq!(fmt_phys_addr(PHYS_ADDR_INVALID), "f.f.f.f");
    }
}
