//! Print remote keys as they arrive.
//!
//!   ember-input-dump [--no-grab] [--any-keyboard] [--no-cec] [--cec DEV]
//!
//! Runs until Ctrl+C or SIGTERM, then drops `Input` (ungrab, release the CEC address). Run it over ssh: with `--any-keyboard` a keyboard on the Pi itself is
//! grabbed and can't send Ctrl+C to the console.
//!
//! Commands on stdin, one per line: `standby` (display standby), `wake` (display wake),
//! `announce` (gated Active Source request), `power` (print the TV's last reported power
//! state). E.g. `(sleep 4; echo standby; sleep 8; echo power) | ember-input-dump --no-grab`.

use ember_input::{Config, Input};
use std::time::Instant;

fn main() {
    let mut cfg = Config::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--no-grab" => cfg.grab = false,
            "--any-keyboard" => cfg.any_keyboard = true,
            "--no-cec" => cfg.cec_device = None,
            "--cec" => cfg.cec_device = args.next().map(Into::into),
            _ => {
                eprintln!(
                    "usage: ember-input-dump [--no-grab] [--any-keyboard] [--no-cec] [--cec DEV]"
                );
                std::process::exit(2);
            }
        }
    }
    // Block SIGINT/SIGTERM before the input thread starts (it inherits the mask), then wait for
    // them here, so a stop runs Input's Drop instead of killing the process mid-grab.
    // SAFETY: plain libc signal-set calls on a local sigset_t.
    let set = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    };
    let t0 = Instant::now();
    let input = Input::start_with(cfg, move |key| {
        println!("{:9.3}s {key:?}", t0.elapsed().as_secs_f64());
    })
    .unwrap_or_else(|e| {
        eprintln!("ember-input-dump: {e}");
        std::process::exit(1);
    });
    let input = std::sync::Arc::new(input);
    // Weak, so the Drop below still runs while this thread waits on stdin.
    let weak = std::sync::Arc::downgrade(&input);
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            let Some(cmds) = weak.upgrade() else { break };
            let t = t0.elapsed().as_secs_f64();
            match line.trim() {
                "standby" => cmds.display_standby(),
                "wake" => cmds.display_wake(),
                "announce" => cmds.announce_active_source(),
                "power" => println!("{t:9.3}s display power: {:?}", cmds.display_power()),
                "" => continue,
                other => {
                    eprintln!("ember-input-dump: unknown command {other:?}");
                    continue;
                }
            }
            println!("{t:9.3}s > {}", line.trim());
        }
    });
    let mut sig = 0;
    // SAFETY: waits on the blocked set built above.
    unsafe { libc::sigwait(&set, &mut sig) };
    drop(input);
    eprintln!("ember-input-dump: stopped");
}
