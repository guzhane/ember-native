//! The file descriptors the DRM loop sleeps on besides the DRM device itself: an eventfd
//! that other threads poke (decoded images, external input), a signalfd for clean exit,
//! and the kernel's uevent socket for HDMI hotplug. Plain libc: each is a few syscalls.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};

fn cvt(r: libc::c_int) -> io::Result<libc::c_int> {
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(r)
    }
}

/// A counter other threads bump to wake the loop. Wakes coalesce: one read clears them all.
pub struct EventFd(OwnedFd);

impl EventFd {
    pub fn new() -> io::Result<Self> {
        let fd = cvt(unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) })?;
        Ok(EventFd(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    pub fn signal(&self) {
        let one: u64 = 1;
        // Only fails when the counter would overflow, i.e. a wake is already pending.
        unsafe { libc::write(self.0.as_raw_fd(), &one as *const u64 as *const _, 8) };
    }

    pub fn drain(&self) {
        let mut n: u64 = 0;
        unsafe { libc::read(self.0.as_raw_fd(), &mut n as *mut u64 as *mut _, 8) };
    }
}

impl AsFd for EventFd {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// SIGINT/SIGTERM/SIGHUP delivered as readable data instead of async handlers.
pub struct Signals(OwnedFd);

impl Signals {
    /// Blocks the signals for the calling thread. Call it before spawning any thread
    /// (threads inherit the mask), or a worker could take the signal and kill the process
    /// without the loop seeing it.
    pub fn block() -> io::Result<Self> {
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            for s in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                libc::sigaddset(&mut set, s);
            }
            cvt(libc::pthread_sigmask(
                libc::SIG_BLOCK,
                &set,
                std::ptr::null_mut(),
            ))?;
            let fd = cvt(libc::signalfd(
                -1,
                &set,
                libc::SFD_NONBLOCK | libc::SFD_CLOEXEC,
            ))?;
            Ok(Signals(OwnedFd::from_raw_fd(fd)))
        }
    }

    /// The signal number, if one arrived.
    pub fn read(&self) -> Option<i32> {
        let mut info: libc::signalfd_siginfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::signalfd_siginfo>();
        let n = unsafe { libc::read(self.0.as_raw_fd(), &mut info as *mut _ as *mut _, size) };
        (n as usize == size).then_some(info.ssi_signo as i32)
    }
}

impl AsFd for Signals {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// Classic BPF: accept a uevent only if it starts with `change` (the header is
/// `action@devpath`).
const CHANGE_ONLY: [libc::sock_filter; 6] = [
    bpf(0x20, 0, 0, 0),           // ld  [0]   (32 bits, big-endian)
    bpf(0x15, 0, 3, 0x6368_616e), // jeq "chan", else drop
    bpf(0x28, 0, 0, 4),           // ldh [4]
    bpf(0x15, 0, 1, 0x6765),      // jeq "ge", else drop
    bpf(0x06, 0, 0, u32::MAX),    // accept
    bpf(0x06, 0, 0, 0),           // drop
];

const fn bpf(code: u16, jt: u8, jf: u8, k: u32) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}

/// Kernel uevents (`NETLINK_KOBJECT_UEVENT`, multicast group 1). Unprivileged processes may
/// listen; we only care about DRM `HOTPLUG=1`, which the HDMI connector raises on plug and
/// unplug. Using the raw kernel feed avoids a libudev dependency.
pub struct Uevents(OwnedFd);

impl Uevents {
    pub fn open() -> io::Result<Self> {
        unsafe {
            let fd = cvt(libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_DGRAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                libc::NETLINK_KOBJECT_UEVENT,
            ))?;
            let fd = OwnedFd::from_raw_fd(fd);
            let mut addr: libc::sockaddr_nl = std::mem::zeroed();
            addr.nl_family = libc::AF_NETLINK as u16;
            addr.nl_groups = 1;
            cvt(libc::bind(
                fd.as_raw_fd(),
                &addr as *const _ as *const libc::sockaddr,
                std::mem::size_of::<libc::sockaddr_nl>() as u32,
            ))?;
            // Only `change@…` messages (a DRM hotplug is one) reach the socket. A USB
            // device that keeps re-enumerating (the remote's dongle does, ~every 1.5 s)
            // floods add/remove/bind events that would each wake the idle loop.
            let mut prog = CHANGE_ONLY;
            let fprog = libc::sock_fprog {
                len: prog.len() as u16,
                filter: prog.as_mut_ptr(),
            };
            if libc::setsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_ATTACH_FILTER,
                &fprog as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::sock_fprog>() as u32,
            ) != 0
            {
                eprintln!("ember: uevent filter: {}", io::Error::last_os_error());
            }
            Ok(Uevents(fd))
        }
    }

    /// Drain every queued message; true if any was a DRM hotplug.
    pub fn hotplug(&self) -> bool {
        let mut buf = [0u8; 4096];
        let mut seen = false;
        loop {
            let n =
                unsafe { libc::recv(self.0.as_raw_fd(), buf.as_mut_ptr() as *mut _, buf.len(), 0) };
            if n <= 0 {
                return seen;
            }
            seen |= is_drm_hotplug(&buf[..n as usize]);
        }
    }
}

impl AsFd for Uevents {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// A kernel uevent is `action@devpath` followed by NUL-separated `KEY=value` pairs.
fn is_drm_hotplug(msg: &[u8]) -> bool {
    let mut fields = msg.split(|&b| b == 0);
    let _header = fields.next();
    let (mut drm, mut hotplug) = (false, false);
    for f in fields {
        drm |= f == b"SUBSYSTEM=drm";
        // SYNTH_ARG_ is how a synthetic uevent carries it: `echo "change $(uuidgen)
        // HOTPLUG=1" > /sys/class/drm/card0/uevent` exercises this path without a cable.
        hotplug |= f == b"HOTPLUG=1" || f == b"SYNTH_ARG_HOTPLUG=1";
    }
    drm && hotplug
}

/// Sleep until one of `fds` is readable or `timeout_ms` passes (-1 = forever).
/// Returns the readiness of each fd, in order.
pub fn wait(fds: &[BorrowedFd<'_>], timeout_ms: i32) -> io::Result<Vec<bool>> {
    let mut pfds: Vec<libc::pollfd> = fds
        .iter()
        .map(|fd| libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    let r = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, timeout_ms) };
    if r < 0 {
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::Interrupted {
            Ok(vec![false; fds.len()])
        } else {
            Err(e)
        };
    }
    Ok(pfds.iter().map(|p| p.revents != 0).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hdmi_hotplug_uevent() {
        let msg = b"change@/devices/platform/display-engine/drm/card0\0ACTION=change\0\
DEVPATH=/devices/platform/display-engine/drm/card0\0SUBSYSTEM=drm\0HOTPLUG=1\0CONNECTOR=53\0SEQNUM=4242\0";
        assert!(is_drm_hotplug(msg));
        let usb = b"add@/devices/usb1/1-1\0ACTION=add\0SUBSYSTEM=usb\0SEQNUM=1\0";
        assert!(!is_drm_hotplug(usb));
        let drm_other = b"change@/devices/x/drm/card0\0ACTION=change\0SUBSYSTEM=drm\0";
        assert!(!is_drm_hotplug(drm_other));
        let synth = b"change@/devices/x/drm/card0\0ACTION=change\0SUBSYSTEM=drm\0SYNTH_UUID=1\0SYNTH_ARG_HOTPLUG=1\0";
        assert!(is_drm_hotplug(synth));
    }

    #[test]
    fn uevent_filter_passes_only_change() {
        unsafe {
            let mut sv = [0i32; 2];
            assert_eq!(
                libc::socketpair(libc::AF_UNIX, libc::SOCK_DGRAM, 0, sv.as_mut_ptr()),
                0
            );
            let mut prog = CHANGE_ONLY;
            let fprog = libc::sock_fprog {
                len: prog.len() as u16,
                filter: prog.as_mut_ptr(),
            };
            let r = libc::setsockopt(
                sv[1],
                libc::SOL_SOCKET,
                libc::SO_ATTACH_FILTER,
                &fprog as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::sock_fprog>() as u32,
            );
            assert_eq!(r, 0);
            for m in [
                &b"add@/devices/usb5/5-1\0ACTION=add\0"[..],
                b"change@/devices/platform/display-engine/drm/card0\0SUBSYSTEM=drm\0HOTPLUG=1\0",
                b"bind@/devices/usb5/5-1\0",
                b"chan",
            ] {
                libc::send(sv[0], m.as_ptr() as *const libc::c_void, m.len(), 0);
            }
            let mut buf = [0u8; 256];
            let mut got = Vec::new();
            loop {
                let n = libc::recv(
                    sv[1],
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                    libc::MSG_DONTWAIT,
                );
                if n <= 0 {
                    break;
                }
                got.push(buf[..n as usize].to_vec());
            }
            libc::close(sv[0]);
            libc::close(sv[1]);
            assert_eq!(got.len(), 1, "only the change@ message passes");
            assert!(is_drm_hotplug(&got[0]));
        }
    }

    #[test]
    fn eventfd_wakes_poll_and_coalesces() {
        let ev = EventFd::new().unwrap();
        assert_eq!(wait(&[ev.as_fd()], 0).unwrap(), vec![false]);
        ev.signal();
        ev.signal();
        assert_eq!(wait(&[ev.as_fd()], 0).unwrap(), vec![true]);
        ev.drain();
        assert_eq!(wait(&[ev.as_fd()], 0).unwrap(), vec![false]);
    }
}
