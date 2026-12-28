//! Shared server state: SQLite store, API clients, bounded art & live-segment registries,
//! background index refresh watcher, and sample-mode state.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ember_data::clients::bazarr::Bazarr;
use ember_data::clients::jellyfin::Jellyfin;
use ember_data::clients::mdblist::Mdblist;
use ember_data::clients::xtream::Xtream;
use ember_data::config::Config;
use ember_data::model::ItemRef;
use ember_data::store::Store;

use crate::art::{default_ui_art_dir, ArtRegistry};
use crate::sample::SampleState;

/// Maximum opaque live-segment URLs retained for `.m3u8` credential-free rewriting.
pub const MAX_LIVE_SEG_TOKENS: usize = 2048;

/// Bounded FIFO/ring map of opaque hex tokens -> upstream segment URLs for live HLS streams.
pub struct LiveSegRegistry {
    map: HashMap<String, String>,
    order: VecDeque<String>,
    cap: usize,
    seq: u64,
}

impl Default for LiveSegRegistry {
    fn default() -> Self {
        Self::new(MAX_LIVE_SEG_TOKENS)
    }
}

impl LiveSegRegistry {
    pub fn new(cap: usize) -> Self {
        Self {
            map: HashMap::with_capacity(cap.min(512)),
            order: VecDeque::with_capacity(cap.min(512)),
            cap: cap.max(1),
            seq: 0,
        }
    }

    /// Registers an upstream URL and returns a short opaque token (contains no URL/credentials).
    pub fn register(&mut self, url: String) -> String {
        self.seq = self.seq.wrapping_add(1);
        // Hash URL + monotonic counter so tokens are unpredictable and never contain credentials.
        let seed = format!("{}:{}:{}", self.seq, ember_data::store::now(), url);
        let token = format!(
            "{}{:08x}",
            ember_data::art::stem(&seed),
            (self.seq & 0xffff_ffff) as u32
        );
        if self.map.len() >= self.cap {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
        self.order.push_back(token.clone());
        self.map.insert(token.clone(), url);
        token
    }

    pub fn get(&self, token: &str) -> Option<String> {
        if token.len() != 24 || !token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        self.map.get(token).cloned()
    }
}

/// Bounded FIFO cache of synced WebVTT payloads keyed by opaque 24-hex-char tokens.
pub struct SyncedSubCache {
    map: HashMap<String, String>,
    order: VecDeque<String>,
    cap: usize,
    seq: u64,
}

impl Default for SyncedSubCache {
    fn default() -> Self {
        Self::new(128)
    }
}

impl SyncedSubCache {
    pub fn new(cap: usize) -> Self {
        Self {
            map: HashMap::with_capacity(cap.min(128)),
            order: VecDeque::with_capacity(cap.min(128)),
            cap: cap.max(1),
            seq: 0,
        }
    }

    pub fn insert(&mut self, vtt: String) -> String {
        self.seq = self.seq.wrapping_add(1);
        let seed = format!("subsync:{}:{}:{}", self.seq, ember_data::store::now(), vtt.len());
        let token = format!(
            "{}{:08x}",
            ember_data::art::stem(&seed),
            (self.seq & 0xffff_ffff) as u32
        );
        if self.map.len() >= self.cap {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
        self.order.push_back(token.clone());
        self.map.insert(token.clone(), vtt);
        token
    }

    pub fn get(&self, token: &str) -> Option<String> {
        if token.len() != 24 || !token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        self.map.get(token).cloned()
    }
}

#[derive(Default, PartialEq, Eq)]
struct MetaSnapshot {
    trex_gen: Option<String>,
    trex_built: Option<String>,
    epg_sync: Option<String>,
}

pub struct AppState {
    pub store: Mutex<Store>,
    pub cfg: Config,
    pub jellyfin: Option<Jellyfin>,
    pub bazarr: Option<Bazarr>,
    pub xtream: Option<Xtream>,
    pub mdblist: Option<Mdblist>,
    /// Short-timeout HTTP client for API / art downloads.
    pub api_http: reqwest::Client,
    /// No-total-timeout HTTP client for long-lived media streams (movies, live TV).
    pub stream_http: reqwest::Client,
    pub art: Mutex<ArtRegistry>,
    pub live_segs: Mutex<LiveSegRegistry>,
    pub external_subs: Mutex<LiveSegRegistry>,
    pub synced_subs: Mutex<SyncedSubCache>,
    pub opensubtitles_base: Option<String>,
    pub sync_art_dir: PathBuf,
    pub ui_art_dir: PathBuf,
    pub web_dir: Option<PathBuf>,
    pub assets_dir: Option<PathBuf>,
    pub sample: bool,
    pub sample_dir: String,
    pub sample_state: Mutex<SampleState>,
    pub no_report: bool,
    pub secrets: Vec<String>,
    pub in_flight_details: Mutex<HashSet<ItemRef>>,
    meta_snap: Mutex<MetaSnapshot>,
    session_seq: AtomicU64,
}

impl AppState {
    pub fn new(
        store: Store,
        cfg: Config,
        jellyfin: Option<Jellyfin>,
        xtream: Option<Xtream>,
        mdblist: Option<Mdblist>,
        opts: StateOptions,
    ) -> Arc<Self> {
        let api_http = ember_data::clients::http_client();
        let bazarr = if opts.sample {
            None
        } else {
            Bazarr::new(api_http.clone(), &cfg.bazarr)
        };
        let stream_http = reqwest::Client::builder()
            .user_agent(concat!("ember-web/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("stream reqwest client");
        let sync_art_dir = opts.sync_art_dir.unwrap_or_else(|| cfg.art_dir());
        let ui_art_dir = opts.ui_art_dir.unwrap_or_else(default_ui_art_dir);
        let secrets: Vec<String> = cfg.secrets().into_iter().map(str::to_string).collect();

        Arc::new(Self {
            store: Mutex::new(store),
            cfg,
            jellyfin,
            bazarr,
            xtream,
            mdblist,
            api_http,
            stream_http,
            art: Mutex::new(ArtRegistry::default()),
            live_segs: Mutex::new(LiveSegRegistry::default()),
            external_subs: Mutex::new(LiveSegRegistry::default()),
            synced_subs: Mutex::new(SyncedSubCache::default()),
            opensubtitles_base: None,
            sync_art_dir,
            ui_art_dir,
            web_dir: opts.web_dir,
            assets_dir: opts.assets_dir,
            sample: opts.sample,
            sample_dir: opts.sample_dir,
            sample_state: Mutex::new(SampleState::new()),
            no_report: opts.no_report,
            secrets,
            in_flight_details: Mutex::new(HashSet::new()),
            meta_snap: Mutex::new(MetaSnapshot::default()),
            session_seq: AtomicU64::new(1),
        })
    }

    pub fn next_play_session_id(&self) -> String {
        let seq = self.session_seq.fetch_add(1, Ordering::Relaxed);
        let ts = ember_data::store::now();
        format!("ember-web-{ts:x}-{seq:x}")
    }

    pub fn scrub(&self, text: &str) -> String {
        let refs: Vec<&str> = self.secrets.iter().map(String::as_str).collect();
        ember_data::mask::scrub(text, &refs)
    }

    /// Checks `meta.trex_gen`, `meta.trex_built`, and `meta.epg_sync` on `store`,
    /// refreshing in-memory Trex search and EPG indices whenever `ember.service`
    /// updates `ember.db` in the background.
    pub fn refresh_indices_if_changed(&self, store: &Store) {
        let trex_gen = store.meta("trex_gen").ok().flatten();
        let trex_built = store.meta("trex_built").ok().flatten();
        let epg_sync = store.meta("epg_sync").ok().flatten();

        let (reload_search, reload_epg) = {
            let mut snap = self.meta_snap.lock().unwrap_or_else(|e| e.into_inner());
            let s_changed = snap.trex_gen != trex_gen || snap.trex_built != trex_built;
            let e_changed = snap.epg_sync != epg_sync;
            if s_changed {
                snap.trex_gen = trex_gen;
                snap.trex_built = trex_built;
            }
            if e_changed {
                snap.epg_sync = epg_sync;
            }
            (s_changed, e_changed)
        };

        if reload_search {
            if let Err(e) = store.prepare_search() {
                eprintln!("ember-web: prepare_search: {e}");
            }
        }
        if reload_epg {
            if let Err(e) = store.prepare_epg() {
                eprintln!("ember-web: prepare_epg: {e}");
            }
        }
    }
}

#[derive(Default)]
pub struct StateOptions {
    pub sync_art_dir: Option<PathBuf>,
    pub ui_art_dir: Option<PathBuf>,
    pub web_dir: Option<PathBuf>,
    pub assets_dir: Option<PathBuf>,
    pub sample: bool,
    pub sample_dir: String,
    pub no_report: bool,
}
