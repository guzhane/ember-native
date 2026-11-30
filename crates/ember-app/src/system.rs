//! Settings → System Info figures and the Power actions.

use std::process::Command as Proc;

use ember_ui::settings::SystemInfo;

/// IPv4 of the first non-loopback interface that is up.
fn ip() -> String {
    let mut out = String::new();
    unsafe {
        let mut ifa: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifa) != 0 {
            return out;
        }
        let mut p = ifa;
        while !p.is_null() {
            let a = &*p;
            p = a.ifa_next;
            if a.ifa_addr.is_null() || (*a.ifa_addr).sa_family as i32 != libc::AF_INET {
                continue;
            }
            if a.ifa_flags & libc::IFF_LOOPBACK as u32 != 0
                || a.ifa_flags & libc::IFF_UP as u32 == 0
            {
                continue;
            }
            let sin = &*(a.ifa_addr as *const libc::sockaddr_in);
            let b = sin.sin_addr.s_addr.to_ne_bytes();
            out = format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3]);
            break;
        }
        libc::freeifaddrs(ifa);
    }
    out
}

fn cpu_temp() -> String {
    std::fs::read_to_string("/sys/class/thermal/thermal_zone0/temp")
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .map(|m| format!("{:.0} °C", m / 1000.0))
        .unwrap_or_default()
}

fn disk() -> String {
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c"/".as_ptr(), &mut st) } != 0 {
        return String::new();
    }
    let gb = |blocks: u64| blocks as f64 * st.f_frsize as f64 / 1e9;
    format!(
        "{:.1} GB free of {:.1} GB",
        gb(st.f_bavail as u64),
        gb(st.f_blocks as u64)
    )
}

/// "Today 04:12" / "28 Nov 05:00" / "Never".
fn when(t: Option<i64>) -> String {
    let Some(t) = t else {
        return "Never".into();
    };
    let tm = |t: i64| {
        let tt = t as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        unsafe { libc::localtime_r(&tt, &mut tm) };
        tm
    };
    let (a, now) = (
        tm(t),
        tm(unsafe { libc::time(std::ptr::null_mut()) } as i64),
    );
    if (a.tm_year, a.tm_yday) == (now.tm_year, now.tm_yday) {
        format!("Today {:02}:{:02}", a.tm_hour, a.tm_min)
    } else {
        const M: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        format!(
            "{} {} {:02}:{:02}",
            a.tm_mday,
            M[a.tm_mon.clamp(0, 11) as usize],
            a.tm_hour,
            a.tm_min
        )
    }
}

pub fn info(last_sync: Option<i64>, syncing: bool) -> SystemInfo {
    SystemInfo {
        ip: ip(),
        cpu_temp: cpu_temp(),
        disk: disk(),
        last_sync: if syncing {
            format!("{} · syncing…", when(last_sync))
        } else {
            when(last_sync)
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    Reboot,
    PowerOff,
}

/// `systemctl reboot|poweroff`, falling back to `sudo -n` (the dev Pi's user has
/// passwordless sudo; polkit may refuse a plain user without a seat).
pub fn power(p: Power) {
    let verb = match p {
        Power::Reboot => "reboot",
        Power::PowerOff => "poweroff",
    };
    let ok = Proc::new("systemctl")
        .arg(verb)
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        let _ = Proc::new("sudo").args(["-n", "systemctl", verb]).status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_is_filled_without_panicking() {
        let i = info(None, false);
        assert_eq!(i.last_sync, "Never");
        assert!(
            when(Some(unsafe { libc::time(std::ptr::null_mut()) } as i64)).starts_with("Today")
        );
    }
}
