//! Raw kernel interfaces: ioctl numbers and the `linux/cec.h` structs, which `libc` doesn't carry.
//! Layouts are checked against the C headers (sizes asserted below).

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

const IOC_WRITE: u64 = 1;
const IOC_READ: u64 = 2;

/// `_IOC(dir, type, nr, size)` from `asm-generic/ioctl.h` (same on x86_64 and aarch64).
pub const fn ioc(dir: u64, ty: u8, nr: u8, size: usize) -> u64 {
    (dir << 30) | ((size as u64) << 16) | ((ty as u64) << 8) | nr as u64
}

// evdev (linux/input.h)
pub const EVIOCGID: u64 = ioc(IOC_READ, b'E', 0x02, 8);
pub const fn eviocgname(len: usize) -> u64 {
    ioc(IOC_READ, b'E', 0x06, len)
}
pub const fn eviocgbit(ev: u8, len: usize) -> u64 {
    ioc(IOC_READ, b'E', 0x20 + ev, len)
}
pub const EVIOCGRAB: u64 = ioc(IOC_WRITE, b'E', 0x90, 4);
pub const EVIOCSMASK: u64 = ioc(IOC_WRITE, b'E', 0x93, 16);

pub const EV_SYN: u16 = 0;
pub const EV_KEY: u16 = 1;
pub const BUS_USB: u16 = 0x03;
/// Bus type of the kernel's CEC remote-control input devices (rc-cec).
pub const BUS_CEC: u16 = 0x1e;

/// `struct input_mask` for EVIOCSMASK.
#[repr(C)]
pub struct InputMask {
    pub ty: u32,
    pub codes_size: u32,
    pub codes_ptr: u64,
}

// CEC (linux/cec.h)
pub const CEC_ADAP_G_PHYS_ADDR: u64 = ioc(IOC_READ, b'a', 1, 2);
pub const CEC_ADAP_G_LOG_ADDRS: u64 = ioc(IOC_READ, b'a', 3, size_of::<CecLogAddrs>());
pub const CEC_ADAP_S_LOG_ADDRS: u64 = ioc(IOC_READ | IOC_WRITE, b'a', 4, size_of::<CecLogAddrs>());
pub const CEC_TRANSMIT: u64 = ioc(IOC_READ | IOC_WRITE, b'a', 5, size_of::<CecMsg>());
pub const CEC_RECEIVE: u64 = ioc(IOC_READ | IOC_WRITE, b'a', 6, size_of::<CecMsg>());
pub const CEC_DQEVENT: u64 = ioc(IOC_READ | IOC_WRITE, b'a', 7, size_of::<CecEvent>());
pub const CEC_S_MODE: u64 = ioc(IOC_WRITE, b'a', 9, 4);

pub const CEC_MODE_INITIATOR: u32 = 0x1;
pub const CEC_MODE_FOLLOWER: u32 = 0x10;
pub const CEC_MODE_EXCL_FOLLOWER: u32 = 0x20;

pub const CEC_LOG_ADDRS_FL_ALLOW_RC_PASSTHRU: u32 = 1 << 1;
pub const CEC_LOG_ADDR_TYPE_PLAYBACK: u8 = 3;
pub const CEC_OP_ALL_DEVTYPE_PLAYBACK: u8 = 0x10;
pub const CEC_EVENT_STATE_CHANGE: u32 = 1;
pub const CEC_EVENT_LOST_MSGS: u32 = 2;
pub const CEC_TX_STATUS_OK: u8 = 1;
pub const CEC_TX_STATUS_NACK: u8 = 4;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CecMsg {
    pub tx_ts: u64,
    pub rx_ts: u64,
    pub len: u32,
    pub timeout: u32,
    pub sequence: u32,
    pub flags: u32,
    pub msg: [u8; 16],
    pub reply: u8,
    pub rx_status: u8,
    pub tx_status: u8,
    pub tx_arb_lost_cnt: u8,
    pub tx_nack_cnt: u8,
    pub tx_low_drive_cnt: u8,
    pub tx_error_cnt: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CecLogAddrs {
    pub log_addr: [u8; 4],
    pub log_addr_mask: u16,
    pub cec_version: u8,
    pub num_log_addrs: u8,
    pub vendor_id: u32,
    pub flags: u32,
    pub osd_name: [u8; 15],
    pub primary_device_type: [u8; 4],
    pub log_addr_type: [u8; 4],
    pub all_device_types: [u8; 4],
    pub features: [[u8; 12]; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CecEvent {
    pub ts: u64,
    pub event: u32,
    pub flags: u32,
    /// Union; for STATE_CHANGE: phys_addr u16, log_addr_mask u16, have_conn_info u16.
    pub raw: [u32; 16],
}

impl CecEvent {
    pub fn state_change(&self) -> (u16, u16) {
        let w = self.raw[0];
        (w as u16, (w >> 16) as u16)
    }
}

const _: () = assert!(size_of::<CecMsg>() == 56);
const _: () = assert!(size_of::<CecLogAddrs>() == 92);
const _: () = assert!(size_of::<CecEvent>() == 80);
const _: () = assert!(size_of::<libc::input_event>() == 24);

/// Zero-initialised kernel struct (all of the above are plain old data).
pub fn zeroed<T: Copy>() -> T {
    // SAFETY: only used for the repr(C) integer-array structs above, for which all-zero is valid.
    unsafe { std::mem::zeroed() }
}

/// `ioctl(fd, req, arg)` with errno turned into `io::Error`.
///
/// # Safety
/// `arg` must point to the type the request expects.
pub unsafe fn ioctl<T>(fd: BorrowedFd, req: u64, arg: *mut T) -> io::Result<()> {
    // The request parameter is c_ulong on glibc and c_int on musl; `as _` covers both.
    if libc::ioctl(fd.as_raw_fd(), req as _, arg) < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_numbers_match_headers() {
        // Values printed by a C program including linux/cec.h and linux/input.h.
        assert_eq!(CEC_ADAP_G_PHYS_ADDR, 0x80026101);
        assert_eq!(CEC_ADAP_G_LOG_ADDRS, 0x805c6103);
        assert_eq!(CEC_ADAP_S_LOG_ADDRS, 0xc05c6104);
        assert_eq!(CEC_TRANSMIT, 0xc0386105);
        assert_eq!(CEC_RECEIVE, 0xc0386106);
        assert_eq!(CEC_DQEVENT, 0xc0506107);
        assert_eq!(CEC_S_MODE, 0x40046109);
        assert_eq!(EVIOCGRAB, 0x40044590);
        assert_eq!(EVIOCGID, 0x80084502);
        assert_eq!(eviocgname(256), 0x81004506);
        assert_eq!(eviocgbit(EV_KEY as u8, 96), 0x80604521);
        assert_eq!(EVIOCSMASK, 0x40104593);
    }

    #[test]
    fn state_change_unpacks_little_endian_union() {
        let mut ev: CecEvent = zeroed();
        ev.raw[0] = 0x0010_1100;
        assert_eq!(ev.state_change(), (0x1100, 0x0010));
    }
}
