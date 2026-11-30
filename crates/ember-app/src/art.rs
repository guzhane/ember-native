//! App-side image downloads. The renderer decodes files only (and caches a failed decode for
//! good), while ember-data hands out `http(s)` URLs for anything sync has not cached (wall
//! posters, search results, episode thumbs, cast). [`Art::resolve`] maps a URL to its local
//! copy, or to an empty string while a background thread downloads it; the shell then re-maps
//! its view models when [`Art::poll`] reports new files.
//!
//! Files live in their own directory (`~/.cache/ember/ui-art`): sync's art cache is pruned to
//! exactly what Home shows. This one is trimmed to [`CAP_BYTES`] at start, oldest first.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use ember_data::art;

/// Downloads in flight at once.
const PARALLEL: usize = 6;
/// Disk budget for the downloaded walls (w185 posters are ~15 KB).
const CAP_BYTES: u64 = 256 * 1024 * 1024;

enum State {
    Pending,
    Ready(String),
    /// A failed download (or an undecodable file), retried after a growing delay: images
    /// requested while the network is still coming up at boot must not stay blank all day.
    Failed {
        at: Instant,
        tries: u32,
    },
}

/// Record a failure of `url` (its `tries`-th) and count it for the next backoff.
fn failed(counts: &mut HashMap<String, u32>, url: &str, tries: u32) -> State {
    counts.insert(url.to_string(), tries.saturating_add(1));
    State::Failed {
        at: Instant::now(),
        tries,
    }
}

/// Wait before retrying a URL that has failed `tries` times: 10 s, 20 s, 40 s, ... up to 1 h.
fn retry_after(tries: u32) -> Duration {
    Duration::from_secs((10u64 << tries.min(9)).min(3600))
}

pub struct Art {
    /// Sync's cache (Home art): looked up, never written.
    sync_dir: Option<PathBuf>,
    dir: PathBuf,
    state: HashMap<String, State>,
    /// Failures so far per URL (cleared on success), for the retry backoff.
    tries: HashMap<String, u32>,
    jobs: Option<Sender<String>>,
    done: Option<Receiver<(String, Result<PathBuf, String>)>>,
    /// Scrubbed from download errors before they are logged (provider host etc.).
    secrets: Vec<String>,
    pending: usize,
    /// Set when downloads landed since the last `poll`.
    fresh: bool,
}

impl Art {
    /// Without a waker (sample mode, tests): only local paths pass through.
    pub fn offline() -> Art {
        Art {
            sync_dir: None,
            dir: PathBuf::new(),
            state: HashMap::new(),
            tries: HashMap::new(),
            jobs: None,
            done: None,
            pending: 0,
            fresh: false,
            secrets: Vec::new(),
        }
    }

    /// Starts the download thread. `wake` runs on it after each finished file.
    pub fn start(dir: PathBuf, sync_dir: PathBuf, wake: Arc<dyn Fn() + Send + Sync>) -> Art {
        let (jobs, job_rx) = mpsc::channel::<String>();
        let (done_tx, done) = mpsc::channel();
        let d = dir.clone();
        let spawned = std::thread::Builder::new()
            .name("ember-art".into())
            .spawn(move || run(d, job_rx, done_tx, wake));
        if let Err(e) = spawned {
            eprintln!("ember: art thread: {e}");
            return Art::offline();
        }
        Art {
            sync_dir: Some(sync_dir),
            dir,
            state: HashMap::new(),
            tries: HashMap::new(),
            jobs: Some(jobs),
            done: Some(done),
            pending: 0,
            fresh: false,
            secrets: Vec::new(),
        }
    }

    /// Values to mask in logged download errors (see `Config::secrets`).
    pub fn with_secrets(mut self, secrets: Vec<String>) -> Art {
        self.secrets = secrets;
        self
    }

    /// A drawable path for `url`: local paths unchanged, a URL's cached copy, or "" while it
    /// downloads (the card draws its placeholder meanwhile).
    pub fn resolve(&mut self, url: &str) -> String {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return url.to_string();
        }
        match self.state.get(url) {
            // Sync prunes its art dir after a full sync: a file found there may be gone
            // (review F3). Look again (or download) instead of pointing at nothing.
            Some(State::Ready(p))
                if self
                    .sync_dir
                    .as_deref()
                    .is_some_and(|d| Path::new(p).starts_with(d))
                    && !Path::new(p).exists() =>
            {
                self.state.remove(url);
            }
            Some(State::Ready(p)) => return p.clone(),
            Some(State::Pending) => return String::new(),
            Some(State::Failed { at, tries }) if at.elapsed() < retry_after(*tries) => {
                return String::new()
            }
            // Never tried, or a failure whose retry is due: look again / download again.
            Some(State::Failed { .. }) | None => {}
        }
        for dir in [self.sync_dir.as_deref(), Some(self.dir.as_path())]
            .into_iter()
            .flatten()
        {
            if let Some(p) = art::find(dir, url).filter(|p| decodable(p)) {
                let p = p.to_string_lossy().into_owned();
                self.state.insert(url.to_string(), State::Ready(p.clone()));
                return p;
            }
        }
        let tries = self.tries.get(url).copied().unwrap_or(0);
        match &self.jobs {
            Some(tx) if tx.send(url.to_string()).is_ok() => {
                self.state.insert(url.to_string(), State::Pending);
                self.pending += 1;
            }
            _ => {
                self.state.insert(
                    url.to_string(),
                    State::Failed {
                        at: Instant::now(),
                        tries,
                    },
                );
            }
        }
        String::new()
    }

    /// Collect finished downloads. True when new files arrived (re-map the views).
    pub fn poll(&mut self) -> bool {
        if let Some(rx) = &self.done {
            while let Ok((url, res)) = rx.try_recv() {
                self.pending = self.pending.saturating_sub(1);
                let st = match res {
                    Ok(p) if decodable(&p) => {
                        self.fresh = true;
                        State::Ready(p.to_string_lossy().into_owned())
                    }
                    // A type the renderer cannot decode: retried only rarely.
                    Ok(_) => failed(&mut self.tries, &url, 9),
                    Err(e) => {
                        let e = ember_player::scrub(&ember_data::mask::mask_url(&e), &self.secrets);
                        eprintln!("ember: art: {e}");
                        let n = self.tries.get(&url).copied().unwrap_or(0);
                        failed(&mut self.tries, &url, n)
                    }
                };
                if matches!(st, State::Ready(_)) {
                    self.tries.remove(&url);
                }
                self.state.insert(url, st);
            }
        }
        std::mem::take(&mut self.fresh)
    }

    /// Downloads still running.
    pub fn pending(&self) -> usize {
        self.pending
    }
}

/// The renderer decodes JPEG, PNG and WebP (it sniffs the content, the extension is only
/// a filter for what downloads are worth keeping).
fn decodable(p: &Path) -> bool {
    matches!(
        p.extension().and_then(|e| e.to_str()),
        Some("jpg" | "jpeg" | "png" | "webp")
    )
}

fn run(
    dir: PathBuf,
    jobs: Receiver<String>,
    done: Sender<(String, Result<PathBuf, String>)>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    trim(&dir, CAP_BYTES);
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("ember: art runtime: {e}");
            return;
        }
    };
    let http = ember_data::clients::http_client();
    rt.block_on(async move {
        let mut queue: VecDeque<String> = VecDeque::new();
        // URLs queued or downloading. A finished one leaves the set, so a later request
        // (the retry of a failed download) is fetched again instead of dropped unanswered.
        let mut seen: HashSet<String> = HashSet::new();
        let mut running = tokio::task::JoinSet::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        // Bridge the std channel into the runtime.
        std::thread::Builder::new()
            .name("ember-art-q".into())
            .spawn(move || {
                while let Ok(u) = jobs.recv() {
                    if tx.send(u).is_err() {
                        return;
                    }
                }
            })
            .ok();
        let mut open = true;
        loop {
            while running.len() < PARALLEL {
                let Some(url) = queue.pop_front() else { break };
                let (http, dir) = (http.clone(), dir.clone());
                running.spawn(async move {
                    let r = art::fetch(&http, &url, &dir).await;
                    (url, r)
                });
            }
            if !open && running.is_empty() && queue.is_empty() {
                return;
            }
            tokio::select! {
                u = rx.recv(), if open => match u {
                    Some(u) => {
                        if seen.insert(u.clone()) {
                            queue.push_back(u);
                        }
                    }
                    None => open = false,
                },
                Some(r) = running.join_next(), if !running.is_empty() => {
                    if let Ok((url, res)) = r {
                        seen.remove(&url);
                        if done.send((url, res)).is_err() {
                            return;
                        }
                        wake();
                    }
                }
            }
        }
    });
}

/// Delete the oldest files until the directory is under `cap` bytes.
fn trim(dir: &Path, cap: u64) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file().then(|| {
                (
                    m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    m.len(),
                    e.path(),
                )
            })
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= cap {
        return;
    }
    files.sort();
    for (_, len, p) in files {
        if total <= cap * 3 / 4 {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_paths_pass_and_urls_wait() {
        let mut a = Art::offline();
        assert_eq!(a.resolve("/x/y.jpg"), "/x/y.jpg");
        assert_eq!(a.resolve(""), "");
        assert_eq!(a.resolve("https://h/p.jpg"), "");
        assert_eq!(a.pending(), 0, "offline never queues");
    }

    #[test]
    fn trims_oldest_first() {
        let d = tempfile_dir();
        for i in 0..4 {
            std::fs::write(d.join(format!("{i}.jpg")), vec![0u8; 100]).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        trim(&d, 250);
        let left: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().collect();
        assert!(left.len() <= 2);
        assert!(d.join("3.jpg").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pruned_sync_art_is_looked_up_again() {
        let d = tempfile_dir().join("sync");
        std::fs::create_dir_all(&d).unwrap();
        let url = "https://h/poster.webp";
        let mut a = Art::offline();
        a.sync_dir = Some(d.clone());
        assert_eq!(a.resolve(url), "", "not cached yet");
        a.state.clear();
        // Sync cached it (WebP is drawable now).
        let p = d.join(format!("{}.webp", ember_data::art::stem(url)));
        std::fs::write(&p, b"x").unwrap();
        let found = a.resolve(url);
        assert_eq!(found, p.to_string_lossy());
        // Sync pruned it: no stale path to a missing file.
        std::fs::remove_file(&p).unwrap();
        assert_eq!(a.resolve(url), "");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn failed_download_is_retried() {
        // A port nothing listens on: every attempt fails at once (like art requested at boot
        // before the network is up).
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let url = format!("http://127.0.0.1:{port}/poster.jpg");
        let d = std::env::temp_dir().join(format!("ember-art-retry-{}", std::process::id()));
        let mut a = Art::start(d.clone(), d.join("sync"), Arc::new(|| {}));
        let settle = |a: &mut Art| {
            let t = Instant::now();
            while a.pending() > 0 && t.elapsed() < Duration::from_secs(5) {
                a.poll();
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        assert_eq!(a.resolve(&url), "");
        settle(&mut a);
        assert_eq!(a.pending(), 0, "first attempt answered");
        assert!(matches!(a.state.get(&url), Some(State::Failed { .. })));
        // The retry is due: it must really be attempted (and answered) again.
        let Some(State::Failed { at, .. }) = a.state.get_mut(&url) else {
            unreachable!()
        };
        *at = Instant::now() - retry_after(0) * 2;
        assert_eq!(a.resolve(&url), "");
        assert_eq!(a.pending(), 1);
        settle(&mut a);
        assert_eq!(a.pending(), 0, "the retry was dropped by the download thread");
        assert!(matches!(
            a.state.get(&url),
            Some(State::Failed { tries: 1, .. })
        ));
        let _ = std::fs::remove_dir_all(&d);
    }

    fn tempfile_dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!("ember-art-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }
}
