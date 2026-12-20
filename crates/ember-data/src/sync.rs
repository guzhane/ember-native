//! Background sync engine (SPEC §6 "Background Sync").
//!
//! [`SyncHandle::start`] spawns one thread (`ember-sync`) with its own single-threaded tokio
//! runtime and its own `ember.db` connection. The UI never waits on it: requests are queued
//! with non-blocking sends, and finished work is announced through the `on_change` callback
//! (called on the sync thread: forward it to the UI loop, e.g. with winit's `EventLoopProxy`,
//! then re-read the [`crate::store::Store`]).
//!
//! Schedule:
//! - on start: incremental refresh (Jellyfin Continue Watching, Trex next episodes), then a full
//!   sync if the last one is older than 20 h;
//! - daily at 05:00 local time: full sync (Trex catalogue, Live TV, Jellyfin library, Trakt
//!   rows, details/ratings for what Home shows, art cache + pruning);
//! - after playback stops ([`SyncHandle::playback`] with `Stopped`): incremental refresh;
//! - Live TV guide ([`crate::epg`]): after each Live TV sync, on start when the stored guide
//!   is older than [`crate::epg::REFRESH_SECS`], then every 3 h; announced as
//!   [`Change::Live`]. A guide failure is only logged: it never counts as a sync problem.
//!
//! Every step fails on its own: a provider outage keeps that part's previous data.

use crate::clients::jellyfin::{Jellyfin, PlaybackReport};
use crate::clients::mdblist::Mdblist;
use crate::clients::trakt::{Trakt, TraktTitle};
use crate::clients::xtream::Xtream;
use crate::clients::{http_client, ClientError};
use crate::config::Config;
use crate::discover;
use crate::model::{ItemRef, Kind, ProfileId, Source};
use crate::rows::{self, Clients};
use crate::store::write::{JellyfinEpisodeRow, JellyfinItemRow};
use crate::store::{now, Store};
use std::cell::Cell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

/// What changed; re-read the matching part of the store and redraw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Home rows (Spotlight, My List, Continue Watching, Trending / New movies and shows).
    Home,
    /// Jellyfin walls and played state.
    Jellyfin,
    /// Trex catalogue, filters and browse rows.
    Trex,
    /// Live TV groups, channels, favourites, and the programme guide
    /// ([`crate::store::Store::epg_now_next`]).
    Live,
    /// Fresh details/ratings for one item (the Info page asked for them).
    Details(ItemRef),
    /// [`SyncHandle::status`] changed (Settings → System Info).
    Status,
}

/// Jellyfin playback report kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackEvent {
    Start,
    Progress,
    Stopped,
}

/// Sync state for System Info.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncStatus {
    pub running: bool,
    /// Unix time of the last finished full sync.
    pub last_full: Option<i64>,
    /// Problems from the last full sync (already masked), e.g. "trakt: log in again".
    pub problems: Vec<String>,
    /// Jellyfin server version from `/System/Info/Public`, once reached.
    pub jellyfin_version: Option<String>,
}

enum Request {
    Full,
    Incremental,
    Details(ItemRef),
    MarkWatched(ItemRef, bool),
    Playback(PlaybackEvent, PlaybackReport),
    Epg,
    Shutdown,
}

/// Engine options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncOptions {
    /// Local hour of the daily full sync.
    pub daily_hour: u8,
    /// Download and prune the art cache (off: leave `~/.cache/ember/art` alone, e.g. tests
    /// or a metered link).
    pub art: bool,
    /// Pause between per-category catalogue requests, to be gentle with the provider.
    pub provider_pause: Duration,
}

impl Default for SyncOptions {
    fn default() -> Self {
        SyncOptions {
            daily_hour: 5,
            art: true,
            provider_pause: Duration::from_millis(150),
        }
    }
}

/// Handle on the sync thread. Dropping it stops the thread after its current request.
pub struct SyncHandle {
    tx: mpsc::UnboundedSender<Request>,
    status: Arc<Mutex<SyncStatus>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SyncHandle {
    /// Starts the sync thread with default [`SyncOptions`]. `on_change` runs on that thread.
    pub fn start(
        cfg: Config,
        on_change: impl Fn(Change) + Send + 'static,
    ) -> std::io::Result<SyncHandle> {
        SyncHandle::start_with(cfg, SyncOptions::default(), on_change)
    }

    pub fn start_with(
        cfg: Config,
        opts: SyncOptions,
        on_change: impl Fn(Change) + Send + 'static,
    ) -> std::io::Result<SyncHandle> {
        let (tx, rx) = mpsc::unbounded_channel();
        let status = Arc::new(Mutex::new(SyncStatus::default()));
        let st = status.clone();
        let thread = std::thread::Builder::new()
            .name("ember-sync".into())
            .spawn(move || run(cfg, opts, rx, Box::new(on_change), st))?;
        Ok(SyncHandle {
            tx,
            status,
            thread: Some(thread),
        })
    }

    /// Settings → "Refresh Library & Catalogue": full sync now.
    pub fn refresh_all(&self) {
        let _ = self.tx.send(Request::Full);
    }

    /// Light refresh of Continue Watching (Jellyfin resume/next up, Trex next episodes).
    pub fn refresh_continue(&self) {
        let _ = self.tx.send(Request::Incremental);
    }

    /// The Info page found [`crate::model::Details::stale`]: fetch provider details and ratings,
    /// then [`Change::Details`].
    pub fn fetch_details(&self, item: ItemRef) {
        let _ = self.tx.send(Request::Details(item));
    }

    /// Sends Mark watched/unwatched to Jellyfin (Trex is local only; call
    /// [`crate::store::Store::mark_watched`] first in both cases so the UI updates at once).
    pub fn mark_watched(&self, item: ItemRef, watched: bool) {
        let _ = self.tx.send(Request::MarkWatched(item, watched));
    }

    /// Refreshes the Live TV programme guide now ([`Change::Live`] when done).
    pub fn refresh_epg(&self) {
        let _ = self.tx.send(Request::Epg);
    }

    /// Jellyfin playback reporting; `Stopped` also refreshes Continue Watching.
    /// For Trex items, call [`crate::store::Store::record_progress`] and then this with
    /// `Stopped` (the report is ignored, the refresh still runs).
    pub fn playback(&self, event: PlaybackEvent, report: PlaybackReport) {
        let _ = self.tx.send(Request::Playback(event, report));
    }

    pub fn status(&self) -> SyncStatus {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Stops the thread and waits for it (in-flight network requests are abandoned).
    pub fn shutdown(mut self) {
        let _ = self.tx.send(Request::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for SyncHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(Request::Shutdown);
    }
}

/// Local UTC offset in seconds at `t` (libc `localtime_r`, honours TZ and DST).
pub fn utc_offset(t: i64) -> i64 {
    let tt = t as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: localtime_r writes into the tm we own; both pointers are valid for the call.
    let ok = unsafe { !libc::localtime_r(&tt, &mut tm).is_null() };
    if ok {
        tm.tm_gmtoff
    } else {
        0
    }
}

/// Next 05:00 local time after `now` (unix seconds). The UTC offset is taken at the target,
/// not at `now`, so a DST change in between does not shift it by an hour.
pub fn next_daily(now: i64, hour: i64) -> i64 {
    let off = utc_offset(now);
    let local = now + off;
    let mut target = local - local.rem_euclid(86400) + hour * 3600;
    if target <= local {
        target += 86400;
    }
    let t = target - off;
    let off_t = utc_offset(t);
    if off_t == off {
        return t;
    }
    let t2 = target - off_t;
    if t2 > now {
        t2
    } else {
        t
    }
}

/// Longest single sleep of the sync loop: the deadlines are wall-clock times, so the loop
/// re-reads the clock this often (NTP stepping a clock that started behind, suspend).
const MAX_SLEEP_SECS: u64 = 600;
/// Longest the startup Jellyfin probe (both candidate URLs) may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

struct Engine {
    cfg: Config,
    opts: SyncOptions,
    clients: Clients,
    db_path: PathBuf,
    art_dir: PathBuf,
    on_change: Box<dyn Fn(Change) + Send>,
    status: Arc<Mutex<SyncStatus>>,
    full_running: Cell<bool>,
    /// Unix time of a retry after a failed full sync (network not up yet, provider down).
    retry_at: Cell<Option<i64>>,
    /// Failed full syncs in a row, for the retry backoff.
    retries: Cell<u32>,
    epg_running: Cell<bool>,
    /// Unix time of the next guide pass.
    epg_at: Cell<i64>,
    /// When this sync thread started: art downloaded since is never pruned.
    started: std::time::SystemTime,
}

impl Engine {
    fn store(&self) -> Option<Store> {
        match Store::open(&self.db_path) {
            Ok(s) => Some(
                s.with_art_dir(&self.art_dir)
                    .with_picon_dir(crate::config::expand(&self.cfg.live.picon_dir)),
            ),
            Err(e) => {
                self.warn(&format!("store: {e}"));
                None
            }
        }
    }

    fn warn(&self, msg: &str) {
        eprintln!("ember sync: {}", self.cfg.scrub(msg));
    }

    fn notify(&self, c: Change) {
        (self.on_change)(c);
    }

    fn set_status(&self, f: impl FnOnce(&mut SyncStatus)) {
        if let Ok(mut s) = self.status.lock() {
            f(&mut s);
        }
        self.notify(Change::Status);
    }
}

fn run(
    cfg: Config,
    opts: SyncOptions,
    mut rx: mpsc::UnboundedReceiver<Request>,
    on_change: Box<dyn Fn(Change) + Send>,
    status: Arc<Mutex<SyncStatus>>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("ember sync: runtime: {e}");
            return;
        }
    };
    let http = http_client();
    let clients = Clients {
        jellyfin: Jellyfin::new(http.clone(), &cfg.jellyfin),
        xtream: Xtream::new(http.clone(), &cfg.xtream),
        trakt: Trakt::new(http.clone(), &cfg.trakt, cfg.trakt_token_path()),
        mdblist: if cfg.mdblist.api_url.is_empty() {
            Mdblist::new(http.clone(), &cfg.mdblist.api_key)
        } else {
            Mdblist::with_base(http.clone(), &cfg.mdblist.api_key, &cfg.mdblist.api_url)
        },
        http,
    };
    let mut clients = clients;
    // Requests that arrive while the Jellyfin probe runs; handled once the loop starts.
    let mut early: Vec<Request> = Vec::new();
    if let Some(jf) = clients.jellyfin.as_mut() {
        let configured = jf.base().to_string();
        // A server that accepts but never answers must not hold up Shutdown (Restart Ember,
        // app exit): the probe races the request channel and gives up after a while.
        let probe = rt.block_on(async {
            let probe = tokio::time::timeout(PROBE_TIMEOUT, jf.resolve());
            tokio::pin!(probe);
            loop {
                tokio::select! {
                    r = &mut probe => break Some(r),
                    req = rx.recv() => match req {
                        None | Some(Request::Shutdown) => break None,
                        Some(r) => early.push(r),
                    },
                }
            }
        });
        let Some(probe) = probe else {
            return;
        };
        let probe = probe.unwrap_or_else(|_| {
            Err(crate::clients::ClientError::Network {
                service: "jellyfin",
                message: "timed out".into(),
            })
        });
        match probe {
            Ok(version) => {
                if jf.base() != configured {
                    eprintln!("ember sync: jellyfin answered on its default port 8096; set jellyfin.url accordingly");
                }
                if let Ok(store) = Store::open(&cfg.db_path()) {
                    let _ = store.set_meta("jellyfin_version", &version);
                }
                if let Ok(mut st) = status.lock() {
                    st.jellyfin_version = Some(version);
                }
            }
            Err(e) => eprintln!(
                "ember sync: {}",
                cfg.scrub(&format!("jellyfin not reachable: {e}"))
            ),
        }
    }
    let eng = Rc::new(Engine {
        db_path: cfg.db_path(),
        art_dir: cfg.art_dir(),
        cfg,
        opts,
        clients,
        on_change,
        status,
        full_running: Cell::new(false),
        retry_at: Cell::new(None),
        retries: Cell::new(0),
        epg_running: Cell::new(false),
        epg_at: Cell::new(i64::MAX),
        started: std::time::SystemTime::now(),
    });
    let local = tokio::task::LocalSet::new();
    local.block_on(&rt, async move {
        for req in early {
            tokio::task::spawn_local(handle(eng.clone(), req));
        }
        if let Some(store) = eng.store() {
            let last = store.last_sync().ok().flatten();
            eng.set_status(|s| s.last_full = last);
            tokio::task::spawn_local(incremental(eng.clone()));
            let epg_last = store.epg_synced().ok().flatten().unwrap_or(0);
            eng.epg_at.set(epg_last + crate::epg::REFRESH_SECS);
            // A changed `jellyfin.libraries` allow-list purges the dropped libraries now.
            let libs_changed = eng.clients.jellyfin.is_some()
                && store
                    .meta("jellyfin_libraries")
                    .ok()
                    .flatten()
                    .unwrap_or_default()
                    != library_filter(&eng.cfg);
            if libs_changed || last.is_none_or(|t| now() - t > 20 * 3600) {
                // The full sync refreshes the guide right after Live TV.
                tokio::task::spawn_local(full(eng.clone()));
            } else if eng.epg_at.get() <= now() {
                tokio::task::spawn_local(epg(eng.clone()));
            }
        }
        loop {
            let full_due = match eng.retry_at.get() {
                Some(r) => r.min(next_daily(now(), eng.opts.daily_hour as i64)),
                None => next_daily(now(), eng.opts.daily_hour as i64),
            };
            let epg_due = eng.epg_at.get();
            let wait = ((full_due.min(epg_due) - now()).max(1) as u64).min(MAX_SLEEP_SECS);
            tokio::select! {
                req = rx.recv() => match req {
                    None | Some(Request::Shutdown) => break,
                    Some(req) => { tokio::task::spawn_local(handle(eng.clone(), req)); }
                },
                _ = tokio::time::sleep(Duration::from_secs(wait)) => {
                    let t = now();
                    if full_due <= t {
                        eng.retry_at.set(None);
                        tokio::task::spawn_local(full(eng.clone()));
                    } else if epg_due <= t {
                        // Pushed forward first so a still-running pass is not restarted.
                        eng.epg_at.set(t + crate::epg::REFRESH_SECS);
                        tokio::task::spawn_local(epg(eng.clone()));
                    }
                }
            }
        }
    });
}

async fn handle(eng: Rc<Engine>, req: Request) {
    handle_inner(eng.clone(), req).await;
    // Checkpointing is this thread's job (UI connections never auto-checkpoint).
    if let Some(store) = eng.store() {
        let _ = store.checkpoint();
    }
    release_heap();
}

/// Give the heap the sync just freed back to the kernel. glibc keeps freed memory in its
/// arenas: after a full sync (provider listings, JSON trees, the catalogue rebuild) ~200 MB
/// stayed resident on the Pi until something else trimmed (the soak, docs/reports/soak/),
/// i.e. all night after the 05:00 sync. A few ms, once per pass.
fn release_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only walks glibc's own arenas; any thread may call it.
    unsafe {
        libc::malloc_trim(0);
    }
}

async fn handle_inner(eng: Rc<Engine>, req: Request) {
    match req {
        Request::Full => full(eng).await,
        Request::Incremental => incremental(eng).await,
        Request::Details(item) => {
            if let Some(x) = &eng.clients.xtream {
                x.reset_failures();
            }
            if let Some(mut store) = eng.store() {
                rows::ensure_details(&mut store, &eng.clients, &item).await;
                // After the provider details: a Trex movie's IMDb id comes with them.
                let (people, logo) = store.trakt_wants(&item).unwrap_or((false, false));
                crate::people::ensure(&store, eng.clients.trakt.as_ref(), &item, people, logo)
                    .await;
            }
            eng.notify(Change::Details(item));
        }
        Request::MarkWatched(item, watched) => {
            if item.source != Source::Jellyfin {
                return;
            }
            if let Some(jf) = &eng.clients.jellyfin {
                match jf.set_played(&item.id, watched).await {
                    Ok(()) => {
                        if item.kind != Kind::Movie {
                            refresh_jellyfin_show(&eng, &item).await;
                        }
                        jellyfin_continue(&eng).await;
                        eng.notify(Change::Jellyfin);
                        eng.notify(Change::Home);
                    }
                    Err(e) => eng.warn(&format!("mark watched: {e}")),
                }
            }
        }
        Request::Playback(event, report) => {
            if let (Some(jf), false) = (&eng.clients.jellyfin, report.item_id.is_empty()) {
                let r = match event {
                    PlaybackEvent::Start => jf.report_start(&report).await,
                    PlaybackEvent::Progress => jf.report_progress(&report).await,
                    PlaybackEvent::Stopped => jf.report_stopped(&report).await,
                };
                if let Err(e) = r {
                    eng.warn(&format!("playback report: {e}"));
                }
            }
            if event == PlaybackEvent::Stopped {
                incremental(eng).await;
            }
        }
        Request::Epg => epg(eng).await,
        Request::Shutdown => {}
    }
}

/// Retry delay after a failed guide pass.
const EPG_RETRY_SECS: i64 = 20 * 60;

async fn epg(eng: Rc<Engine>) {
    epg_pass(&eng).await;
    release_heap();
}

/// One Live TV guide pass (see [`crate::epg::sync_guide`]); nothing when one is running.
async fn epg_pass(eng: &Engine) {
    let Some(x) = &eng.clients.xtream else {
        return;
    };
    if eng.epg_running.replace(true) {
        return;
    }
    if let Some(mut store) = eng.store() {
        let t0 = now();
        match crate::epg::sync_guide(x, &mut store, eng.opts.provider_pause).await {
            Ok(rep) => {
                eng.epg_at.set(t0 + crate::epg::REFRESH_SECS);
                if !rep.errors.is_empty() {
                    eng.warn(&format!(
                        "epg: {} of {} guide ids failed: {}",
                        rep.ids - rep.filled,
                        rep.ids,
                        rep.errors.join("; ")
                    ));
                }
                if rep.ids > 0 {
                    eng.notify(Change::Live);
                }
            }
            Err(e) => {
                eng.epg_at.set(now() + EPG_RETRY_SECS);
                eng.warn(&e);
            }
        }
        truncate_wal(eng, &store);
    }
    eng.epg_running.set(false);
}

async fn refresh_jellyfin_show(eng: &Engine, item: &ItemRef) {
    let (Some(jf), Some(mut store)) = (&eng.clients.jellyfin, eng.store()) else {
        return;
    };
    let series = if item.kind == Kind::Episode {
        store
            .conn
            .query_row(
                "SELECT series_id FROM jellyfin_episodes WHERE id=?",
                [&item.id],
                |r| r.get::<_, String>(0),
            )
            .ok()
    } else {
        Some(item.id.clone())
    };
    if let Some(sid) = series {
        if let Ok(eps) = jf.episodes(&sid, None).await {
            let _ = store.upsert_jellyfin(&[], &eps);
        }
    }
}

/// `jellyfin.libraries` normalised, as stored in `meta.jellyfin_libraries` after a library
/// sync (a change forces a library sync on start, which purges the dropped libraries).
fn library_filter(cfg: &Config) -> String {
    let mut l: Vec<String> = cfg
        .jellyfin
        .libraries
        .iter()
        .map(|n| n.trim().to_lowercase())
        .filter(|n| !n.is_empty())
        .collect();
    l.sort();
    l.join("\n")
}

/// Library ids to fetch from: `[None]` (everything) without an allow-list, else the ids of
/// the allowed `/UserViews`. An allow-list that matches nothing is an error, so a renamed
/// library never empties the local copy.
async fn jellyfin_parents(eng: &Engine, jf: &Jellyfin) -> Result<Vec<Option<String>>, String> {
    let wanted = library_filter(&eng.cfg);
    if wanted.is_empty() {
        return Ok(vec![None]);
    }
    let views = jf
        .views()
        .await
        .map_err(|e| format!("jellyfin libraries: {e}"))?;
    let mut ids = Vec::new();
    let mut missing = Vec::new();
    for name in wanted.split('\n') {
        let found: Vec<_> = views
            .iter()
            .filter(|v| v.name.trim().to_lowercase() == name)
            .map(|v| Some(v.id.clone()))
            .collect();
        if found.is_empty() {
            missing.push(name.to_string());
        }
        ids.extend(found);
    }
    if !missing.is_empty() {
        let names: Vec<&str> = views.iter().map(|v| v.name.as_str()).collect();
        eng.warn(&format!(
            "jellyfin: libraries not found: {} (server has: {})",
            missing.join(", "),
            names.join(", ")
        ));
    }
    if ids.is_empty() {
        return Err(
            "jellyfin: none of the configured libraries exist; keeping the previous library".into(),
        );
    }
    Ok(ids)
}

/// Resume + Next Up from the allowed libraries.
async fn jellyfin_continue_fetch(
    eng: &Engine,
    jf: &Jellyfin,
) -> Result<
    (
        Vec<JellyfinItemRow>,
        Vec<JellyfinEpisodeRow>,
        Vec<JellyfinEpisodeRow>,
    ),
    String,
> {
    let (mut movies, mut resume_eps, mut next_eps) = (Vec::new(), Vec::new(), Vec::new());
    for p in jellyfin_parents(eng, jf).await? {
        let (m, e) = jf
            .resume_in(p.as_deref())
            .await
            .map_err(|e| e.to_string())?;
        let n = jf
            .next_up_in(24, p.as_deref())
            .await
            .map_err(|e| e.to_string())?;
        movies.extend(m);
        resume_eps.extend(e);
        next_eps.extend(n);
    }
    Ok((movies, resume_eps, next_eps))
}

/// Jellyfin Resume + Next Up → `jellyfin_continue` (one entry per show). False when the server
/// could not be reached (worth retrying); true when done or when Jellyfin is not configured.
async fn jellyfin_continue(eng: &Engine) -> bool {
    let (Some(jf), Some(mut store)) = (&eng.clients.jellyfin, eng.store()) else {
        return true;
    };
    let Ok((movies, resume_eps, next_eps)) = jellyfin_continue_fetch(eng, jf).await else {
        eng.warn("jellyfin: continue watching unavailable");
        return false;
    };
    let mut eps = resume_eps.clone();
    eps.extend(next_eps.iter().cloned());
    if store.upsert_jellyfin(&movies, &eps).is_err() {
        return true; // a local DB problem; retrying the network won't help
    }
    let mut rows: Vec<(String, String, i64)> = movies
        .iter()
        .map(|m| (m.id.clone(), "movie".into(), m.last_played))
        .collect();
    let mut shows: HashSet<String> = HashSet::new();
    for e in resume_eps.iter().chain(next_eps.iter()) {
        if !shows.insert(e.series_id.clone()) {
            continue;
        }
        let series_last: i64 = store
            .conn
            .query_row(
                "SELECT COALESCE(MAX(last_played), 0) FROM jellyfin_episodes WHERE series_id=?",
                [&e.series_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        rows.push((
            e.id.clone(),
            "episode".into(),
            e.last_played.max(series_last),
        ));
    }
    let _ = store.set_jellyfin_continue(&rows);
    true
}

/// Startup / after playback: Continue Watching sources only.
async fn incremental(eng: Rc<Engine>) {
    // At boot the app starts before the network is up: retry Continue Watching with the full
    // sync's backoff (5 s, 10 s, ...) for a few minutes rather than leaving it empty until the
    // next playback or the daily sync.
    let mut failures = 0;
    while !jellyfin_continue(&eng).await && failures < INCREMENTAL_RETRIES {
        tokio::time::sleep(Duration::from_secs(retry_delay(failures) as u64)).await;
        failures += 1;
    }
    if let (Some(x), Some(mut store)) = (&eng.clients.xtream, eng.store()) {
        // Shows in any profile's Trex history need their episode list for "next episode".
        let shows: HashSet<String> = store
            .trex_history_series()
            .unwrap_or_default()
            .into_iter()
            .collect();
        for sid in shows {
            let _ = x.series_info_cached(&mut store, &sid).await;
        }
    }
    eng.notify(Change::Home);
}

/// `meta` key set while an empty Jellyfin library answer is waiting for a second opinion.
const JF_EMPTY_KEY: &str = "jellyfin_empty_seen";

/// Whether a library answer of `n` items may replace the stored one. An empty answer while
/// the store has items (a server mid-rescan, a permission glitch) is refused once and taken
/// only when the next sync's answer is empty too.
fn accept_jellyfin_library(store: &Store, n: usize) -> bool {
    if n > 0 {
        let _ = store
            .conn
            .execute("DELETE FROM meta WHERE key = ?1", [JF_EMPTY_KEY]);
        return true;
    }
    let have: i64 = store
        .conn
        .query_row("SELECT COUNT(*) FROM jellyfin_items", [], |r| r.get(0))
        .unwrap_or(0);
    if have == 0 || store.meta(JF_EMPTY_KEY).ok().flatten().is_some() {
        let _ = store
            .conn
            .execute("DELETE FROM meta WHERE key = ?1", [JF_EMPTY_KEY]);
        return true;
    }
    let _ = store.set_meta(JF_EMPTY_KEY, &now().to_string());
    false
}

fn problem(problems: &mut Vec<String>, eng: &Engine, msg: String) {
    let msg = eng.cfg.scrub(&msg);
    eng.warn(&msg);
    problems.push(msg);
}

async fn full(eng: Rc<Engine>) {
    if eng.full_running.replace(true) {
        return;
    }
    eng.set_status(|s| s.running = true);
    full_inner(&eng).await;
    if let Some(store) = eng.store() {
        let _ = store.checkpoint();
    }
    eng.full_running.set(false);
    release_heap();
}

async fn full_inner(eng: &Rc<Engine>) {
    let mut problems = Vec::new();
    if let Some(x) = &eng.clients.xtream {
        x.reset_failures();
    }
    if let Some(mut store) = eng.store() {
        let ok = full_steps(eng, &mut store, &mut problems).await;
        // Only a sync whose sources answered counts; otherwise retry soon with a growing delay
        // instead of waiting for tomorrow. The appliance starts before the network is up, so
        // the first retries must come within seconds, not minutes.
        let stamp = if ok {
            let t = now();
            let _ = store.set_meta("last_full_sync", &t.to_string());
            eng.retries.set(0);
            Some(t)
        } else {
            let n = eng.retries.get();
            eng.retries.set(n.saturating_add(1));
            eng.retry_at.set(Some(now() + retry_delay(n)));
            None
        };
        eng.set_status(|s| {
            s.running = false;
            if stamp.is_some() {
                s.last_full = stamp;
            }
            s.problems = problems;
        });
    } else {
        eng.set_status(|s| s.running = false);
    }
}

/// Continue Watching retries after a failed incremental refresh (5 s ... 320 s, ~10 min).
const INCREMENTAL_RETRIES: u32 = 7;

/// Longest retry delay after failed full syncs.
const RETRY_SECS: i64 = 15 * 60;
/// First retry delay after a failed full sync (doubles per failure up to [`RETRY_SECS`]).
const RETRY_MIN_SECS: i64 = 5;

/// Delay before the next full sync after `failures` failed ones in a row:
/// 5 s, 10 s, 20 s, ... capped at 15 minutes.
fn retry_delay(failures: u32) -> i64 {
    RETRY_MIN_SECS
        .saturating_mul(1i64.checked_shl(failures.min(20)).unwrap_or(i64::MAX))
        .min(RETRY_SECS)
}

/// Runs every step; false when a configured source's main fetch failed.
async fn full_steps(eng: &Engine, store: &mut Store, problems: &mut Vec<String>) -> bool {
    let mut ok = true;
    // 1. Trex catalogue, 2. Live TV
    if let Some(x) = &eng.clients.xtream {
        match sync_trex(eng, x, store).await {
            Ok(()) => eng.notify(Change::Trex),
            Err(e) => {
                ok = false;
                problem(problems, eng, e)
            }
        }
        match sync_live(eng, x, store).await {
            Ok(()) => eng.notify(Change::Live),
            Err(e) => {
                ok = false;
                problem(problems, eng, e)
            }
        }
        // Guide for the (possibly new) channel list; a pass already running is waited for.
        while eng.epg_running.get() {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        eng.epg_at.set(now() + crate::epg::REFRESH_SECS);
        epg_pass(eng).await;
    }
    // 3. Jellyfin library (only the allowed libraries; the replace purges the rest)
    if let Some(jf) = &eng.clients.jellyfin {
        let lib = async {
            let mut items: Vec<JellyfinItemRow> = Vec::new();
            let mut eps: Vec<JellyfinEpisodeRow> = Vec::new();
            for p in jellyfin_parents(eng, jf).await? {
                let p = p.as_deref();
                let err = |e: ClientError| format!("jellyfin library: {e}");
                items.extend(jf.items_in("Movie", p).await.map_err(err)?);
                items.extend(jf.items_in("Series", p).await.map_err(err)?);
                eps.extend(jf.all_episodes_in(p).await.map_err(err)?);
            }
            let mut seen = HashSet::new();
            items.retain(|i| seen.insert(i.id.clone()));
            let mut seen = HashSet::new();
            eps.retain(|e| seen.insert(e.id.clone()));
            Ok::<_, String>((items, eps))
        };
        match lib.await {
            Ok((items, _)) if !accept_jellyfin_library(store, items.len()) => {
                ok = false;
                problem(
                    problems,
                    eng,
                    "jellyfin: the server listed no items; keeping the previous library \
                     (an empty one is accepted when the next sync agrees)"
                        .into(),
                );
            }
            Ok((items, e)) => {
                if let Err(err) = store.replace_jellyfin_library(&items, &e) {
                    problem(problems, eng, format!("jellyfin: store: {err}"));
                } else {
                    let _ = store.set_meta("jellyfin_libraries", &library_filter(&eng.cfg));
                }
                eng.notify(Change::Jellyfin);
            }
            Err(e) => {
                ok = false;
                problem(problems, eng, e)
            }
        }
    }
    jellyfin_continue(eng).await;
    // 4. Trakt-driven rows
    compute_rows(eng, store, problems).await;
    eng.notify(Change::Home);
    eng.notify(Change::Trex);
    // 5. Art for what Home, Trex browse and Live favourites show; prune the rest.
    if eng.opts.art {
        cache_art(eng, store).await;
        eng.notify(Change::Home);
    }
    // 6. Housekeeping: cache rows nobody refreshed in weeks, then shrink the WAL.
    match store.purge_caches() {
        Ok(p) if p != crate::store::Purged::default() => eprintln!(
            "ember sync: purged {} details, {} mdblist, {} trakt, {} usage, {} episode rows",
            p.details, p.mdblist, p.trakt, p.usage, p.episodes
        ),
        Ok(_) => {}
        Err(e) => eng.warn(&format!("purge: {e}")),
    }
    truncate_wal(eng, store);
    ok
}

/// `wal_checkpoint(TRUNCATE)`; logged when a reader kept the WAL from shrinking.
fn truncate_wal(eng: &Engine, store: &Store) {
    match store.checkpoint_truncate() {
        Ok((busy, log, done)) if busy != 0 => {
            eprintln!("ember sync: wal checkpoint busy ({done} of {log} frames), retried passively")
        }
        Ok(_) => {}
        Err(e) => eng.warn(&format!("wal checkpoint: {e}")),
    }
}

async fn sync_trex(eng: &Engine, x: &Xtream, store: &mut Store) -> Result<(), String> {
    let c = &eng.cfg.xtream;
    let mut b = crate::catalogue::CatalogueBuilder::new(&c.lang_prefix, &c.cam_categories);
    let (vc, sc) = (x.vod_categories().await, x.series_categories().await);
    if let (Err(e), Err(_)) = (&vc, &sc) {
        return Err(format!("trex: categories: {e}"));
    }
    let movie_cats = vc.as_ref().map(|v| b.wanted(v)).unwrap_or_default();
    let show_cats = sc.as_ref().map(|v| b.wanted(v)).unwrap_or_default();
    if movie_cats.is_empty() && show_cats.is_empty() {
        return Err("trex: no matching VOD categories (prefix or provider problem?)".into());
    }
    for cat in &movie_cats {
        let rows = x.vod_streams(Some(&cat.id)).await.ok();
        b.add_movies(cat, rows.as_ref());
        tokio::time::sleep(eng.opts.provider_pause).await; // be gentle with the provider
    }
    for cat in &show_cats {
        let rows = x.series(Some(&cat.id)).await.ok();
        b.add_series(cat, rows.as_ref());
        tokio::time::sleep(eng.opts.provider_pause).await;
    }
    let (cat, failed) = b.finish();
    let prev = store.trex_counts().map_err(|e| e.to_string())?;
    crate::catalogue::sanity_check(&cat, failed, prev, c.min_movies, c.min_series)?;
    store
        .replace_trex_catalogue(&cat)
        .map_err(|e| format!("trex: store: {e}"))
}

async fn sync_live(eng: &Engine, x: &Xtream, store: &mut Store) -> Result<(), String> {
    let cats = x
        .live_categories()
        .await
        .map_err(|e| format!("live: {e}"))?;
    let streams = x
        .live_streams(None)
        .await
        .map_err(|e| format!("live: {e}"))?;
    let (groups, chans) = crate::catalogue::live_from(&cats, &streams);
    let (groups, chans, missing) =
        crate::catalogue::curate_live(groups, chans, &eng.cfg.live.groups);
    if !missing.is_empty() {
        eng.warn(&format!(
            "live: configured groups not found: {}",
            missing.join(", ")
        ));
    }
    if chans.is_empty() {
        return Err("live: no channels; keeping the previous list".into());
    }
    store
        .replace_live(&groups, &chans)
        .map_err(|e| format!("live: store: {e}"))?;
    if !eng.cfg.live.favourites.is_empty() {
        let missing = store
            .set_live_favourites_by_name(&eng.cfg.live.favourites)
            .map_err(|e| e.to_string())?;
        if !missing.is_empty() {
            eng.warn(&format!(
                "live: favourites not found: {}",
                missing.join(", ")
            ));
        }
    }
    Ok(())
}

/// Currently trending for `kind`, cached in `trakt_cache` so an outage reuses the previous list.
async fn trakt_trending(eng: &Engine, store: &Store, kind: Kind) -> Vec<TraktTitle> {
    let key = format!("trending:{}", kind.as_str());
    if let Some(t) = &eng.clients.trakt {
        if let Ok(list) = t.trending(kind, 50).await {
            if let Ok(s) = serde_json::to_string(&list) {
                let _ = store.trakt_put(&key, &s);
            }
            return list;
        }
    }
    store
        .trakt_get(&key)
        .ok()
        .flatten()
        .and_then(|(_, d)| serde_json::from_str(&d).ok())
        .unwrap_or_default()
}

/// Weekly most-watched for `kind`, cached in `trakt_cache` so an outage reuses last week's.
async fn weekly(eng: &Engine, store: &Store, kind: Kind) -> Vec<TraktTitle> {
    let key = format!("weekly:{}", kind.as_str());
    if let Some(t) = &eng.clients.trakt {
        if let Ok(list) = t.weekly(kind, 60).await {
            if let Ok(s) = serde_json::to_string(&list) {
                let _ = store.trakt_put(&key, &s);
            }
            return list;
        }
    }
    store
        .trakt_get(&key)
        .ok()
        .flatten()
        .and_then(|(_, d)| serde_json::from_str(&d).ok())
        .unwrap_or_default()
}

/// Caches the owner's Trakt watched movie and show key sets when OAuth-authenticated.
async fn sync_trakt_watched(eng: &Engine, store: &Store) {
    let Some(t) = &eng.clients.trakt else {
        return;
    };
    if !t.authed().await {
        return;
    }
    for kind in [Kind::Movie, Kind::Show] {
        if let Ok(keys) = t.watched(kind).await {
            let list: Vec<String> = keys.into_iter().collect();
            if let Ok(s) = serde_json::to_string(&list) {
                let _ = store.trakt_put(&format!("watched:{}", kind.as_str()), &s);
            }
        }
    }
}

/// Replace a row unless tonight's is short and the previous one was a full row.
fn keep_or_set(store: &mut Store, name: &str, items: &[ItemRef]) {
    let prev = store.home_row(name).unwrap_or_default();
    if items.len() < 8 && prev.len() >= 8 {
        return;
    }
    let _ = store.set_home_row(name, items);
}

async fn compute_rows(eng: &Engine, store: &mut Store, problems: &mut Vec<String>) {
    let c = &eng.clients;
    let t = now();
    let today = rows::local_day(t);
    let today_str = today.to_string();
    let same_day = store.meta("home_rows_day").ok().flatten().as_deref()
        == Some(today_str.as_str())
        && !store.home_row("spotlight").unwrap_or_default().is_empty();

    if !same_day {
        let (tm, ts) = (
            trakt_trending(eng, store, Kind::Movie).await,
            trakt_trending(eng, store, Kind::Show).await,
        );
        let (wm, ws) = (
            weekly(eng, store, Kind::Movie).await,
            weekly(eng, store, Kind::Show).await,
        );
        let bm = rows::blend_trakt(&tm, &wm);
        let bs = rows::blend_trakt(&ts, &ws);
        sync_trakt_watched(eng, store).await;

        let mut check = |what: &str, r: crate::store::Result<Vec<rows::Resolved>>| match r {
            Ok(v) => v,
            Err(e) => {
                problem(problems, eng, format!("rows: {what}: {e}"));
                Vec::new()
            }
        };
        let rm = check("resolve movies", rows::resolve(store, Kind::Movie, &bm));
        let rs = check("resolve shows", rows::resolve(store, Kind::Show, &bs));

        let spot = rows::spotlight(store, c, &rm, &rs, today).await;
        if !spot.is_empty() {
            let _ = store.set_home_row("spotlight", &spot);
        }
        let spot_now = store.home_row("spotlight").unwrap_or_default();
        let spot_tkeys: Vec<String> = spot_now
            .iter()
            .take(rows::SPOT_N)
            .map(|it| discover::item_keys(store, it).0)
            .collect();
        let _ = store.record_impressions(today, 0, "spotlight", &spot_tkeys);
        // Logos for Spotlight items that have none of their own (cached, misses included).
        if c.trakt.is_some() {
            for item in &spot_now {
                let (_, logo) = store.trakt_wants(item).unwrap_or((false, false));
                if logo {
                    crate::people::ensure(store, c.trakt.as_ref(), item, false, true).await;
                }
            }
        }

        let (year, _, _) = crate::text::civil_from_days(today);
        let trend_seen = store
            .last_impression_days(&[0], &["trending"], today - rows::TREND_COOLDOWN_DAYS, today)
            .unwrap_or_default();
        let new_seen = store
            .last_impression_days(&[0], &["discovery"], today - rows::NEW_COOLDOWN_DAYS, today)
            .unwrap_or_default();
        // Trending first: New skips anything already trending.
        for (kind, resolved, new_cat, k) in [
            (
                Kind::Movie,
                &rm,
                eng.cfg.xtream.new_movie_category.as_str(),
                "movie",
            ),
            (
                Kind::Show,
                &rs,
                eng.cfg.xtream.new_show_category.as_str(),
                "show",
            ),
        ] {
            let trend =
                rows::trex_trending(store, c, kind, resolved, year as i32, today, &trend_seen)
                    .await;
            keep_or_set(store, &format!("trex_{k}_trend"), &trend);
            let trend_now = store
                .home_row(&format!("trex_{k}_trend"))
                .unwrap_or_default();
            let trend_tkeys: Vec<String> = trend_now
                .iter()
                .take(rows::ROW_MAX)
                .map(|it| discover::item_keys(store, it).0)
                .collect();
            let _ = store.record_impressions(today, 0, "trending", &trend_tkeys);
            match rows::trex_new(store, kind, new_cat, &trend_now, t, today, &new_seen) {
                Ok(new) => keep_or_set(store, &format!("trex_{k}_new"), &new),
                Err(e) => problem(problems, eng, format!("rows: trex new: {e}")),
            }
        }

        let mut spot_exclude = HashSet::new();
        for it in spot_now.iter().take(rows::SPOT_N) {
            spot_exclude.extend(discover::item_keys(store, it).1);
        }
        match discover::daily_picks(store, today, &spot_exclude) {
            Ok(picks) => {
                let _ = store.set_home_row("daily_picks", &picks);
                let tkeys: Vec<String> = picks
                    .iter()
                    .take(rows::ROW_MAX)
                    .map(|it| discover::item_keys(store, it).0)
                    .collect();
                let _ = store.record_impressions(today, 0, "discovery", &tkeys);
            }
            Err(e) => problem(problems, eng, format!("rows: daily_picks: {e}")),
        }

        let mut theme_exclude = spot_exclude;
        for it in store
            .home_row("daily_picks")
            .unwrap_or_default()
            .iter()
            .take(rows::ROW_MAX)
        {
            theme_exclude.extend(discover::item_keys(store, it).1);
        }
        match discover::daily_theme(store, today, &theme_exclude) {
            Ok(Some((theme_id, title, items))) => {
                let _ = store.set_home_row("daily_theme", &items);
                let _ = store.set_meta("daily_theme_title", &title);
                let _ = store.record_theme(today, &theme_id);
                let tkeys: Vec<String> = items
                    .iter()
                    .take(rows::ROW_MAX)
                    .map(|it| discover::item_keys(store, it).0)
                    .collect();
                let _ = store.record_impressions(today, 0, "discovery", &tkeys);
            }
            Ok(None) => {
                let _ = store.set_home_row("daily_theme", &[]);
                let _ = store.set_meta("daily_theme_title", "");
            }
            Err(e) => problem(problems, eng, format!("rows: daily_theme: {e}")),
        }

        let _ = store.set_meta("home_rows_day", &today_str);
    }

    let mut shared_exclude = HashSet::new();
    for it in store
        .home_row("spotlight")
        .unwrap_or_default()
        .iter()
        .take(rows::SPOT_N)
        .chain(
            store
                .home_row("daily_picks")
                .unwrap_or_default()
                .iter()
                .take(rows::ROW_MAX),
        )
        .chain(
            store
                .home_row("daily_theme")
                .unwrap_or_default()
                .iter()
                .take(rows::ROW_MAX),
        )
    {
        shared_exclude.extend(discover::item_keys(store, it).1);
    }

    for p in profile_ids(store) {
        let day_key = format!("profile_picks_day:{}", p.0);
        if !same_day || store.meta(&day_key).ok().flatten().as_deref() != Some(today_str.as_str())
        {
            match discover::profile_picks(store, c, p, today, &shared_exclude).await {
                Ok(items) => {
                    let _ = store.set_profile_home_row(p, "profile_picks", &items);
                    let tkeys: Vec<String> = items
                        .iter()
                        .map(|it| discover::item_keys(store, it).0)
                        .collect();
                    let _ = store.record_impressions(today, p.0, "profile_picks", &tkeys);
                    let _ = store.set_meta(&day_key, &today_str);
                }
                Err(e) => problem(problems, eng, format!("rows: profile_picks ({}): {e}", p.0)),
            }
        }
    }

    // Ratings/details only for spotlight, trending, my_list, and continue (skipping
    // daily_picks, daily_theme, and profile_picks to protect MDBList's 900/day cap).
    let mut home_items: Vec<ItemRef> = Vec::new();
    for p in profile_ids(store) {
        if let Ok(home) = store.home(p) {
            for it in home
                .spotlight
                .into_iter()
                .map(|s| s.item)
                .chain(
                    home.rows
                        .into_iter()
                        .filter(|r| {
                            matches!(
                                r.id,
                                "my_list" | "continue" | "trex_movie_trend" | "trex_show_trend"
                            )
                        })
                        .flat_map(|r| r.items)
                        .map(|c| c.item),
                )
            {
                if !home_items.contains(&it) {
                    home_items.push(it);
                }
            }
        }
    }
    for it in home_items {
        if it.kind != Kind::Episode {
            rows::ensure_details(store, c, &it).await;
        }
    }
}

/// Every profile (at least the default one, should the table be unreadable).
fn profile_ids(store: &Store) -> Vec<ProfileId> {
    match store.profiles() {
        Ok(p) if !p.is_empty() => p.into_iter().map(|p| p.id).collect(),
        _ => vec![ProfileId::DEFAULT],
    }
}

async fn cache_art(eng: &Engine, store: &Store) {
    let mut urls: Vec<String> = Vec::new();
    let mut seen_urls: HashSet<String> = HashSet::new();
    let mut push = |s: &str| {
        if !s.is_empty() && seen_urls.insert(s.to_string()) {
            urls.push(s.to_string());
        }
    };
    for p in profile_ids(store) {
        if let Ok(home) = store.home(p) {
            for s in &home.spotlight {
                push(&s.backdrop);
                push(&s.logo);
            }
            for c in home.rows.iter().flat_map(|r| r.items.iter()) {
                push(&c.image);
            }
        }
    }
    for kind in [Kind::Movie, Kind::Show] {
        // Images only: the same for every profile.
        for r in store
            .trex_browse(ProfileId::DEFAULT, kind)
            .unwrap_or_default()
        {
            for c in &r.items {
                push(&c.image);
            }
        }
    }
    for ch in store.live_favourites().unwrap_or_default() {
        if ch.picon.is_none() {
            push(&ch.icon);
        }
    }
    let mut keep: HashSet<String> = HashSet::new();
    for u in urls {
        let path = if u.starts_with("http://") || u.starts_with("https://") {
            match crate::art::fetch(&eng.clients.http, &u, &eng.art_dir).await {
                Ok(p) => p,
                Err(_) => continue,
            }
        } else {
            PathBuf::from(u)
        };
        if path.starts_with(&eng.art_dir) {
            if let Some(n) = path.file_name() {
                keep.insert(n.to_string_lossy().into_owned());
            }
        }
    }
    // Never wipe the cache because nothing could be listed (e.g. a broken store read).
    // Files a current row still points at stay too: the UI may hold their paths.
    if !keep.is_empty() {
        match store.art_refs() {
            Ok(refs) => {
                crate::art::prune(&eng.art_dir, &keep, &refs, eng.started);
            }
            Err(e) => eng.warn(&format!("art prune skipped: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_jellyfin_library_needs_two_syncs() {
        let mut s = Store::open_in_memory().unwrap();
        assert!(
            accept_jellyfin_library(&s, 0),
            "nothing stored: nothing to protect"
        );
        let row = JellyfinItemRow {
            id: "j".into(),
            kind: "movie".into(),
            title: "T".into(),
            sort_name: "t".into(),
            ..Default::default()
        };
        s.replace_jellyfin_library(&[row], &[]).unwrap();
        assert!(
            !accept_jellyfin_library(&s, 0),
            "first empty answer refused"
        );
        assert!(accept_jellyfin_library(&s, 3), "a normal answer clears it");
        assert!(
            !accept_jellyfin_library(&s, 0),
            "refused again after a good sync"
        );
        assert!(accept_jellyfin_library(&s, 0), "two in a row agree");
        assert!(s.meta(JF_EMPTY_KEY).unwrap().is_none());
    }

    #[test]
    fn retry_backoff_starts_fast_and_caps() {
        assert_eq!(retry_delay(0), 5);
        assert_eq!(retry_delay(1), 10);
        assert_eq!(retry_delay(4), 80);
        assert_eq!(retry_delay(8), RETRY_SECS);
        assert_eq!(retry_delay(u32::MAX), RETRY_SECS);
    }

    #[test]
    fn next_daily_is_ahead_and_within_a_day() {
        let t = 1_750_000_000;
        let n = next_daily(t, 5);
        assert!(n > t && n - t <= 86400 + 3600, "{}", n - t);
        let local = n + utc_offset(n);
        assert_eq!(local.rem_euclid(86400), 5 * 3600);
    }

    #[test]
    fn next_daily_hits_the_hour_every_day_of_a_year() {
        // Whatever TZ the test runs in (DST included), the target is 05:00 local and ahead.
        let mut t = 1_767_225_600; // 2026-01-01
        for _ in 0..365 {
            let n = next_daily(t, 5);
            assert!(n > t && n - t <= 86400 + 3600);
            assert_eq!((n + utc_offset(n)).rem_euclid(86400), 5 * 3600);
            t += 86400;
        }
    }
}
