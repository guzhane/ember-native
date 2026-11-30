//! evdev nodes: which ones belong to a remote, and opening them grabbed with REL masked.

use crate::keymap;
use crate::sys::{self, InputMask};
use std::fs::OpenOptions;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// USB ID of the 2.4 GHz "XING WEI 2.4G" air-mouse remote.
pub const AIRMOUSE_VID: u16 = 0x1915;
pub const AIRMOUSE_PID: u16 = 0x1025;

/// Which input sources a scan accepts.
#[derive(Clone, Copy, Debug)]
pub struct Filter {
    /// Also take any other device with remote-ish keys (a USB keyboard on the Pi). Off by default
    /// because on a desktop it would grab the developer's own keyboard.
    pub any_keyboard: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The air-mouse (any of its nodes).
    AirMouse,
    /// The TV remote via the kernel's rc-cec keymap.
    Cec,
    Keyboard,
}

/// Identity read from a node before deciding to keep it.
#[derive(Clone, Debug)]
pub struct Info {
    pub bustype: u16,
    pub vendor: u16,
    pub product: u16,
    pub name: String,
    /// Whether the node can send at least one key we map.
    pub has_mapped_key: bool,
}

/// Decide whether a node is ours. Every node of the air-mouse dongle is taken and grabbed, even
/// one without a key we map: a key it sends (its power button on the "System Control" node)
/// must never reach logind or the console. Masked to keys, a node that has none never wakes us.
/// Other nodes without a mapped key (the board's power button) are left alone.
pub fn classify(info: &Info, filter: Filter) -> Option<Kind> {
    if info.bustype == sys::BUS_USB && info.vendor == AIRMOUSE_VID && info.product == AIRMOUSE_PID {
        return Some(Kind::AirMouse);
    }
    if !info.has_mapped_key {
        return None;
    }
    if info.bustype == sys::BUS_CEC {
        Some(Kind::Cec)
    } else if filter.any_keyboard {
        Some(Kind::Keyboard)
    } else {
        None
    }
}

/// Is `name` (a /dev/input entry) an evdev node?
pub fn is_event_node(name: &str) -> bool {
    name.strip_prefix("event")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// An open, grabbed remote node.
pub struct Device {
    pub path: PathBuf,
    pub kind: Kind,
    pub name: String,
    pub fd: OwnedFd,
    grabbed: bool,
}

impl Device {
    /// Open `path` if it's a remote node. `Ok(None)` means "not ours".
    pub fn open(path: &Path, filter: Filter, grab: bool) -> io::Result<Option<Device>> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)?;
        let fd: OwnedFd = file.into();
        let info = read_info(&fd)?;
        let Some(kind) = classify(&info, filter) else {
            return Ok(None);
        };
        mask_to_keys(&fd)?;
        if grab {
            set_grab(&fd, true)?;
        }
        Ok(Some(Device {
            path: path.to_owned(),
            kind,
            name: info.name,
            fd,
            grabbed: grab,
        }))
    }

    /// Read every pending event, returning `(code, value)` of key events. `Err` with ENODEV
    /// means the device was unplugged.
    pub fn read_keys(&self, out: &mut Vec<(u16, i32)>) -> io::Result<()> {
        let mut buf: [libc::input_event; 32] = [sys::zeroed(); 32];
        loop {
            let size = std::mem::size_of_val(&buf);
            // SAFETY: reading into a correctly sized buffer of POD structs.
            let n = unsafe { libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), size) };
            if n < 0 {
                let e = io::Error::last_os_error();
                return if e.kind() == io::ErrorKind::WouldBlock {
                    Ok(())
                } else {
                    Err(e)
                };
            }
            if n == 0 {
                return Err(io::Error::from_raw_os_error(libc::ENODEV));
            }
            let count = n as usize / std::mem::size_of::<libc::input_event>();
            out.extend(
                buf[..count]
                    .iter()
                    .filter(|e| e.type_ == sys::EV_KEY)
                    .map(|e| (e.code, e.value)),
            );
            if count < buf.len() {
                return Ok(());
            }
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        if self.grabbed {
            // Closing the fd releases the grab anyway; be explicit for clarity. Errors (device
            // already gone) don't matter.
            let _ = set_grab(&self.fd, false);
        }
    }
}

/// EVIOCGRAB takes its flag as the ioctl argument itself, not through a pointer: any non-null
/// argument grabs, so a pointer to 0 would grab too.
fn set_grab(fd: &OwnedFd, on: bool) -> io::Result<()> {
    // SAFETY: EVIOCGRAB reads no memory; the argument is an integer.
    if unsafe { libc::ioctl(fd.as_raw_fd(), sys::EVIOCGRAB as _, on as libc::c_ulong) } < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn read_info(fd: &OwnedFd) -> io::Result<Info> {
    let mut id = [0u16; 4]; // struct input_id: bustype, vendor, product, version
                            // SAFETY: EVIOCGID fills an 8-byte struct input_id.
    unsafe { sys::ioctl(fd.as_fd(), sys::EVIOCGID, id.as_mut_ptr())? };
    let mut name = [0u8; 256];
    // SAFETY: EVIOCGNAME(len) writes at most len bytes.
    unsafe { sys::ioctl(fd.as_fd(), sys::eviocgname(name.len()), name.as_mut_ptr())? };
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    const KEY_BYTES: usize = keymap::MAX_MAPPED as usize / 8 + 1;
    let mut keys = [0u8; KEY_BYTES];
    // SAFETY: EVIOCGBIT(EV_KEY, len) writes at most len bytes of the key bitmap.
    unsafe {
        sys::ioctl(
            fd.as_fd(),
            sys::eviocgbit(sys::EV_KEY as u8, KEY_BYTES),
            keys.as_mut_ptr(),
        )?
    };
    let has_mapped_key = keymap::MAPPED
        .iter()
        .any(|&c| keys[c as usize / 8] & (1 << (c % 8)) != 0);
    Ok(Info {
        bustype: id[0],
        vendor: id[1],
        product: id[2],
        name: String::from_utf8_lossy(&name[..end]).into_owned(),
        has_mapped_key,
    })
}

/// Let only EV_SYN and EV_KEY through to this fd. The air-mouse's gyro streams EV_REL (and the
/// consumer node EV_ABS/EV_MSC) while the remote is merely held; masked events are dropped in
/// the kernel, and a SYN_REPORT with nothing left in its packet isn't delivered, so motion
/// never wakes the thread.
fn mask_to_keys(fd: &OwnedFd) -> io::Result<()> {
    // The kernel copies the bitmap in whole `unsigned long`s and rejects a shorter codes_size.
    let types: u64 = (1 << sys::EV_SYN) | (1 << sys::EV_KEY);
    let mut mask = InputMask {
        ty: sys::EV_SYN as u32,
        codes_size: 8,
        codes_ptr: &types as *const u64 as u64,
    };
    // SAFETY: mask points at a valid input_mask whose codes_ptr outlives the call.
    unsafe { sys::ioctl(fd.as_fd(), sys::EVIOCSMASK, &mut mask) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(bus: u16, vid: u16, pid: u16, keys: bool) -> Info {
        Info {
            bustype: bus,
            vendor: vid,
            product: pid,
            name: String::new(),
            has_mapped_key: keys,
        }
    }

    #[test]
    fn classifies_remotes() {
        let f = Filter {
            any_keyboard: false,
        };
        assert_eq!(
            classify(&info(3, 0x1915, 0x1025, true), f),
            Some(Kind::AirMouse)
        );
        assert_eq!(
            classify(&info(3, 0x1915, 0x1025, false), f),
            Some(Kind::AirMouse),
            "every dongle node is grabbed, keys or not"
        );
        assert_eq!(classify(&info(0x1e, 0, 0, true), f), Some(Kind::Cec));
        assert_eq!(
            classify(&info(3, 0x046d, 0xc31c, true), f),
            None,
            "desktop keyboard untouched"
        );
        let all = Filter { any_keyboard: true };
        assert_eq!(
            classify(&info(3, 0x046d, 0xc31c, true), all),
            Some(Kind::Keyboard)
        );
        assert_eq!(
            classify(&info(0x19, 0, 1, false), all),
            None,
            "power button"
        );
    }

    #[test]
    fn event_node_names() {
        assert!(is_event_node("event0"));
        assert!(is_event_node("event17"));
        assert!(!is_event_node("event"));
        assert!(!is_event_node("mouse0"));
        assert!(!is_event_node("eventX"));
        assert!(!is_event_node("by-id"));
    }
}
