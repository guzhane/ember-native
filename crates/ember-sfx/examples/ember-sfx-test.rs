//! Play each Felt tap sound, then a burst of overlapping cursor ticks, then check that muting
//! releases the device, then idle long enough for the device to close on its own.
//!
//!   ember-sfx-test [DEVICE] [HOLD_SECS]   # default: "default"; on the Pi: ember_hdmi
//!
//! While muted it holds for HOLD_SECS (default 0.3) and prints "holding muted", so another
//! process (e.g. `aplay -D ember_hdmi`) can check that the device really is free.

use ember_sfx::{Config, Sfx, Sound};
use std::thread::sleep;
use std::time::{Duration, Instant};

fn main() {
    let device = std::env::args().nth(1).unwrap_or_else(|| "default".into());
    let hold: f64 = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.3);
    let sfx = Sfx::new(Config {
        device: device.clone(),
        ..Config::default()
    })
    .unwrap_or_else(|e| {
        eprintln!("ember-sfx-test: {e}");
        std::process::exit(1);
    });
    for s in Sound::ALL {
        println!("{s:?}");
        sfx.play(s);
        sleep(Duration::from_millis(700));
    }
    println!("cursor burst (overlapping, 60 ms apart)");
    for _ in 0..8 {
        sfx.play(Sound::Cursor);
        sleep(Duration::from_millis(60));
    }
    sleep(Duration::from_millis(400));
    // Mute in the middle of a sound, the way the app does before mpv opens the device.
    sfx.play(Sound::Notify);
    sleep(Duration::from_millis(30));
    let t = Instant::now();
    let released = sfx.mute();
    let returned = t.elapsed();
    let ok = released.wait(ember_sfx::RELEASE_WAIT);
    println!(
        "mute() returned in {returned:?}; released={ok} after {:?}",
        t.elapsed()
    );
    sfx.play(Sound::Click); // dropped while muted
    println!("holding muted {hold} s");
    use std::io::Write;
    let _ = std::io::stdout().flush();
    sleep(Duration::from_secs_f64(hold));
    let t = Instant::now();
    sfx.unmute();
    println!("unmute() returned in {:?}", t.elapsed());
    println!("unmuted: click");
    sfx.play(Sound::Click);
    let idle = Config::default().idle_close;
    println!("idle: device should close {idle:?} after the click");
    sleep(idle + Duration::from_secs(1));
    println!("done");
}
