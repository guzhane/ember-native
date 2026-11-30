//! Line commands on stdin (a FIFO on the Pi, a pipe on the desktop): a key name as for
//! `--keys`, `shot FILE.png` (read back the next frame sent to the screen), `mark TEXT` (a
//! label in the `EMBER_LATENCY` log) or `quit`. EOF just
//! ends the reader thread.

use std::io::BufRead;

use ember_core::Key;

use crate::shell::{Inbox, Msg};

pub fn spawn_stdin(inbox: Inbox) {
    let spawned = std::thread::Builder::new()
        .name("ember-stdin".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { return };
                let line = line.trim();
                let msg = match line.split_once(' ') {
                    Some(("shot", p)) => Msg::Shot(p.trim().into()),
                    Some(("mark", m)) => {
                        // Labels the latency log (EMBER_LATENCY) for the keys that follow.
                        eprintln!("latency: mark {}", m.trim());
                        continue;
                    }
                    _ if line.is_empty() => continue,
                    _ if line == "quit" || line == "q" => Msg::Quit,
                    _ => match Key::parse(line) {
                        Some(k) => Msg::Key(k),
                        None => {
                            eprintln!("ember: stdin: unknown command '{line}'");
                            continue;
                        }
                    },
                };
                inbox.send(msg);
            }
        });
    if let Err(e) = spawned {
        eprintln!("ember: stdin reader: {e}");
    }
}
