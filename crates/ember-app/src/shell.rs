//! The appliance shell: one Home page (`app.rs`/`draw.rs`), three ember-ui page screens
//! (Jellyfin, Trex, Live TV) under a shared top menu, and a stack of pushed screens (Info,
//! Live group, keyboard, Settings, the playback OSD). It owns the data store and sync, the
//! image downloads, the player session, UI sounds and the remotes, and turns every screen
//! [`Outcome`] into navigation, a store write, a sync request or a player command.
//!
//! Backends (`desktop.rs`, `kms/`) drive it through a small surface: `start`, `pump` on every
//! wakeup, `key`, `tick`, `animating`, `next_deadline`, `draw`, and `session` for video.
//! Exactly one thing is focused at a time: a page whose focus is elsewhere (the top menu, a
//! modal above it) is drawn with `widgets::with_focus_hidden`.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ember_core::Key;
use ember_data::clients::bazarr::{
    find_subtitles_via_bazarr_for, Bazarr, SubtitleFindOutcome,
};
use ember_data::model::SubtitleLang;
use ember_data::clients::jellyfin::{Jellyfin, PlaybackReport};
use ember_data::clients::mdblist::Mdblist;
use ember_data::clients::opensubtitles::OpenSubtitles;
use ember_data::clients::xtream::{StreamKind, Xtream};
use ember_data::config::Config;
use ember_data::model::ProfileId;
use ember_data::store::{ProfileError, Store, PROFILE_COLORS};
use ember_data::sync::{Change, PlaybackEvent, SyncHandle};
use ember_player::{EndReason, Event, LoadRequest, Profile};
use ember_render::Renderer;
use ember_sfx::{Sfx, Sound};
use ember_ui::info::InfoScreen;
use ember_ui::jellyfin::JellyfinScreen;
use ember_ui::keyboard::Keyboard;
use ember_ui::live::{Channel as LiveChannel, LiveGroup, LiveTv};
use ember_ui::osd::{Osd, PlaybackState, UpNextModel};
use ember_ui::pinpad::PinPad;
use ember_ui::profiles::{ProfileModel, ProfilePicker};
use ember_ui::settings::{Settings, SettingsModel};
use ember_ui::trex::{ResultsRequest, TrexScreen};
use ember_ui::widgets::{self, Page, NAV_GEAR};
use ember_ui::{
    AudioOutput, Command, ItemRef, Kind, Outcome, PinPurpose, PlayRequest, Route, Screen, Source,
};

use crate::app::App;
use crate::art::Art;
use crate::gl::ProcFn;
use crate::idle::{DisplayPower, Idle, LogOnly};
use crate::playback::{self, Session, Start, What};
use crate::upnext::{Step, UpNextClock};
use crate::{draw, map, sample, system};

/// Wakes the event loop from any thread.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// What other threads (stdin/FIFO, remotes, sync) hand the loop.
pub enum Msg {
    Key(Key),
    /// Read back the next frame that goes to the screen and save it as a PNG.
    Shot(PathBuf),
    Quit,
    Data(Change),
    /// A background subtitle search finished: `(url, matches_profile_lang)` pairs for the
    /// newly discovered tracks, plus the one-line result for the OSD.
    SubtitlesFound {
        item: ItemRef,
        added: Vec<(String, bool)>,
        notice: String,
        auto: bool,
    },
}

/// How long the OSD keeps a subtitle search result before it clears.
const SUBTITLE_NOTICE: Duration = Duration::from_secs(5);

/// Sender side of the loop's inbox; cheap to clone into threads.
#[derive(Clone)]
pub struct Inbox {
    tx: Sender<Msg>,
    waker: Waker,
}

impl Inbox {
    pub fn new(waker: Waker) -> (Inbox, Receiver<Msg>) {
        let (tx, rx) = mpsc::channel();
        (Inbox { tx, waker }, rx)
    }

    pub fn send(&self, m: Msg) {
        if matches!(m, Msg::Key(_)) {
            crate::latency::received();
        }
        if self.tx.send(m).is_ok() {
            (self.waker)();
        }
    }

    pub fn key(&self, k: Key) {
        self.send(Msg::Key(k));
    }

    pub fn waker(&self) -> Waker {
        self.waker.clone()
    }
}

/// Shell options from the command line.
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub sample_dir: String,
    /// Mockup data instead of the store.
    pub sample: bool,
    /// Never send playback progress or watched state to Jellyfin.
    pub no_report: bool,
    pub no_sync: bool,
    pub no_sfx: bool,
    /// Log Reboot / Power Off / Restart instead of doing them.
    pub no_power: bool,
    /// `--idle-standby-secs`: overrides `[display] idle_standby_mins` (zero disables).
    pub idle_standby: Option<Duration>,
    /// Offscreen screenshot run: no sync, sounds, remotes or playback.
    pub shot: bool,
    /// Pi: read the remotes (evdev + CEC).
    pub remotes: bool,
    /// With `remotes`: HDMI-CEC too (`--no-cec` leaves the adapter closed: no address claim,
    /// standby and wake are logged and dropped).
    pub cec: bool,
    pub pi: bool,
    /// Start playing this file or URL (debugging).
    pub play: Option<String>,
    pub keys: Vec<Key>,
    /// Start in the boot loading state (logo + dots over Home until Home is ready);
    /// `loading_hold` keeps it up (screenshots).
    pub loading: bool,
    pub loading_hold: bool,
}

#[derive(Default)]
pub struct Pump {
    pub dirty: bool,
    pub shot: Option<PathBuf>,
    pub exit: Option<Exit>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Exit {
    Quit,
    Restart,
}

enum Layer {
    Info(Box<InfoScreen>),
    LiveGroup {
        screen: LiveGroup,
        id: String,
        name: String,
    },
    Keyboard(Keyboard),
    Settings(Settings),
    Osd(Box<Osd>),
    Profiles(ProfilePicker),
    PinPad(PinPad),
}

impl Layer {
    fn screen(&self) -> &dyn Screen {
        match self {
            Layer::Info(s) => s.as_ref(),
            Layer::LiveGroup { screen, .. } => screen,
            Layer::Keyboard(s) => s,
            Layer::Settings(s) => s,
            Layer::Osd(s) => s.as_ref(),
            Layer::Profiles(s) => s,
            Layer::PinPad(s) => s,
        }
    }

    fn screen_mut(&mut self) -> &mut dyn Screen {
        match self {
            Layer::Info(s) => s.as_mut(),
            Layer::LiveGroup { screen, .. } => screen,
            Layer::Keyboard(s) => s,
            Layer::Settings(s) => s,
            Layer::Osd(s) => s.as_mut(),
            Layer::Profiles(s) => s,
            Layer::PinPad(s) => s,
        }
    }

    /// A page-like layer (the Live group grid) keeps the top menu above it.
    fn is_page(&self) -> bool {
        self.screen().page().is_some()
    }
}

struct Data {
    cfg: Config,
    store: Store,
    sync: Option<SyncHandle>,
    jf: Option<Jellyfin>,
    xt: Option<Xtream>,
    bazarr: Option<Bazarr>,
    /// Resolves a TMDb ID to IMDb for OpenSubtitles searches (`None` without a key).
    mdb: Option<Mdblist>,
}

const ART_SETTLE: Duration = Duration::from_millis(400);
/// While the display sleeps and CEC can report its power state: how often to ask whether the
/// owner turned it on with its own remote (a wakeup with no frame). Without a report there is
/// no wakeup at all.
const POWER_CHECK: Duration = Duration::from_secs(60);
/// First look at the projector's power state after start, and between retries.
const START_CHECK: Duration = Duration::from_secs(8);
/// Asleep with nothing to wait for: an "infinite" deadline that cannot overflow `Instant`.
const FAR: Duration = Duration::from_secs(24 * 3600);
/// Jellyfin progress reports / Trex history writes while playing.
const REPORT_EVERY: Duration = Duration::from_secs(10);

pub struct Shell {
    opts: Options,
    /// The boot loading overlay (crate::boot), while it shows.
    loading: Option<crate::boot::Loading>,
    home: App,
    page: Page,
    /// Top-menu focus on the Jellyfin / Trex / Live pages (Home keeps its own).
    menu: Option<usize>,
    jellyfin: JellyfinScreen,
    trex: TrexScreen,
    live: LiveTv,
    stack: Vec<Layer>,
    data: Option<Data>,
    art: Art,
    art_dirty: Option<Instant>,
    trex_answered: Vec<ResultsRequest>,
    inbox: Option<Inbox>,
    rx: Option<Receiver<Msg>>,
    session: Option<Session>,
    /// OSD file info from the store until mpv knows the tracks.
    play_fileinfo: String,
    /// Channels of the list a live channel was started from (OSD quick list).
    zap_list: Vec<LiveChannel>,
    sfx: Option<Sfx>,
    #[cfg(target_os = "linux")]
    input: Option<ember_input::Input>,
    gl: Option<ProcFn>,
    drm_display: Option<ember_player::DrmDisplay>,
    audio: AudioOutput,
    exit: Option<Exit>,
    last_minute: u64,
    /// Per page (Jellyfin, Trex, Live): has it had a key yet? Until then fresh data rebuilds
    /// the screen, so it opens on its first content rather than where an empty build left it.
    touched: [bool; 4],
    /// Unix time the Live TV guide answers change next (re-map then; no polling).
    epg_until: Option<i64>,
    /// A local write (watched, My List, playback history) changed what Home shows; re-read it
    /// when Home comes back. Otherwise `Store::home()` (~17 ms on the Pi) runs only on sync
    /// changes and art arrivals, never on a key press.
    home_stale: bool,
    /// Display power: the idle-standby timer and whether the projector is asleep.
    idle: Idle,
    /// Asleep and CEC can report power: when to look next (see `POWER_CHECK`).
    power_check: Option<Instant>,
    /// After start: when to ask CEC whether the projector is off (then start asleep, without
    /// sending a standby), and how many more tries if it has not answered yet.
    start_check: Option<(Instant, u8)>,
    /// Standby commands sent (tests).
    standbys: u32,
    /// `EMBER_LATENCY`: keys handled since the last frame.
    latency: Vec<crate::latency::Mark>,
    /// The Trex search index needs (re)building: at start and after a catalogue sync. Done
    /// in [`Shell::idle`], so no keystroke pays it (~200-330 ms on the Pi).
    search_stale: bool,
    /// When the OSD's subtitle notice (a Bazarr result) clears.
    subtitle_notice_until: Option<Instant>,
    /// True once the user manually picked a subtitle track (or Off) in the current session.
    user_chose_subtitle: bool,
    /// Whose watch history and My List every store call reads and writes
    /// (`meta.active_profile`).
    active_profile: ProfileId,
    /// `--sample` (no store): an in-memory store for the profiles only, so the picker, the
    /// PIN pad and Settings → Profile work on the mockup library too.
    sample_store: Option<Store>,
    /// The playing episode's next episode and the Up-next card's timing.
    up_next: Option<UpNext>,
    /// Up-next advances started (tests).
    advances: u32,
}

/// Autoplay of the next episode for the playing one (spec §3).
struct UpNext {
    next: ember_data::model::NextEpisode,
    /// Thumb URL or path (resolved through `Art` when the card shows).
    thumb: String,
    clock: UpNextClock,
}

impl UpNext {
    fn model(&self, thumb: String, countdown: u8) -> UpNextModel {
        let n = &self.next;
        UpNextModel {
            title: if n.title.is_empty() {
                n.show_title.clone()
            } else {
                n.title.clone()
            },
            label: format!("S{} · E{}", n.season, n.episode),
            thumb,
            countdown: Some(countdown),
        }
    }
}

/// An end of playback moves on to the next episode only for a real EOF while the Up-next
/// card shows (not cancelled). An error end, or an EOF the card never showed for (a dropped
/// stream reporting EOF early), behaves as before.
fn advances_at_end(eof: bool, up_next: Option<&UpNext>) -> bool {
    eof && up_next.is_some_and(|u| u.clock.on_eof())
}

fn profile_model(p: &ember_data::model::Profile) -> ProfileModel {
    ProfileModel {
        id: p.id.0,
        name: p.name.clone(),
        color: p.color,
        has_pin: p.has_pin,
        autoplay: p.autoplay,
        subtitle_lang: p.subtitle_lang.as_str().to_string(),
    }
}

/// The remembered profile (`meta.active_profile`), or profile 1 when it is unset or gone.
fn saved_profile(store: &Store) -> ProfileId {
    let id = store
        .meta("active_profile")
        .ok()
        .flatten()
        .and_then(|v| v.trim().parse().ok())
        .map(ProfileId);
    match id {
        Some(id) if matches!(store.profile(id), Ok(Some(_))) => id,
        _ => ProfileId::DEFAULT,
    }
}

/// The keyboard's lowercase grid: the first letter of a profile name in uppercase.
fn capitalise(name: &str) -> String {
    let name = name.trim();
    let mut cs = name.chars();
    match cs.next() {
        Some(c) => c.to_uppercase().chain(cs).collect(),
        None => String::new(),
    }
}

/// A new profile's colour: the first palette colour no profile uses yet.
fn next_color(profiles: &[ProfileModel]) -> u8 {
    let n = PROFILE_COLORS.len() as u8;
    (0..n)
        .find(|c| !profiles.iter().any(|p| p.color % n == *c))
        .unwrap_or((profiles.len() % n as usize) as u8)
}

fn minute_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() / 60)
        .unwrap_or(0)
}

/// The OSD line for a finished Bazarr search.
fn subtitle_notice(o: &SubtitleFindOutcome) -> String {
    match o.added.as_slice() {
        _ if !o.matched => "Not found in Bazarr".into(),
        [] => "No new subtitles found".into(),
        [s] => {
            let name = [&s.title, &s.lang]
                .into_iter()
                .find(|n| !n.is_empty())
                .map_or("", String::as_str);
            if name.is_empty() {
                "Added subtitle".into()
            } else {
                format!("Added {name} subtitle")
            }
        }
        many => format!("Added {} subtitles", many.len()),
    }
}

fn is_arrow(k: Key) -> bool {
    matches!(k, Key::Up | Key::Down | Key::Left | Key::Right)
}

/// The config's secrets, set once the config is loaded (see `scrub`).
static SECRETS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// Error text for the journal: the config's secrets (provider host, users, passwords,
/// tokens) and URL credentials masked (review F2).
fn scrub(text: impl std::fmt::Display) -> String {
    ember_player::scrub(
        &text.to_string(),
        SECRETS.get().map_or(&[][..], |v| v.as_slice()),
    )
}

impl Shell {
    /// Opens the store (unless `--sample`, or nothing is configured) and builds every page
    /// from it. No threads start here: the DRM backend must block signals first.
    pub fn new(opts: Options, now: Instant) -> Shell {
        let data = if opts.sample { None } else { open_data() };
        Shell::with_data(opts, data, now)
    }

    fn with_data(mut opts: Options, data: Option<Data>, now: Instant) -> Shell {
        if let Some(d) = &data {
            let _ = SECRETS.set(d.cfg.secrets().into_iter().map(String::from).collect());
        }
        if data.is_none() && !opts.sample {
            eprintln!("ember: no sources configured: showing the sample library");
            opts.sample = true;
        }
        let dir = opts.sample_dir.clone();
        let (home, jf, tx, live) = if data.is_some() {
            (
                sample::HomeData::default(),
                Default::default(),
                Default::default(),
                Default::default(),
            )
        } else {
            (
                sample::home(&dir),
                ember_ui::jellyfin::sample_data(&dir),
                ember_ui::trex::sample_data(&dir),
                ember_ui::live::sample_model(&dir),
            )
        };
        let audio = data
            .as_ref()
            .and_then(|d| d.store.meta("audio_output").ok().flatten())
            .and_then(|s| parse_audio(&s))
            .unwrap_or(if opts.pi {
                AudioOutput::Passthrough
            } else {
                AudioOutput::HdmiAuto
            });
        let idle_timeout = if opts.shot {
            None
        } else {
            opts.idle_standby.or_else(|| {
                let mins = data
                    .as_ref()
                    .map_or(ember_data::config::DisplayConfig::default(), |d| {
                        d.cfg.display.clone()
                    })
                    .idle_standby_mins;
                Some(Duration::from_secs(u64::from(mins) * 60))
            })
        };
        let idle = Idle::new(idle_timeout, now);
        match idle.timeout() {
            Some(t) => eprintln!(
                "ember: display: idle standby timeout {} s (on the menus)",
                t.as_secs()
            ),
            None if !opts.shot => eprintln!("ember: display idle standby off"),
            None => {}
        }
        if opts.no_report {
            eprintln!("ember: --no-report: Jellyfin playback and watched reporting disabled");
        }
        let mut shell = Shell {
            home: App::new(home, now),
            page: Page::Home,
            menu: None,
            jellyfin: JellyfinScreen::new(jf, now),
            trex: TrexScreen::new(tx, now),
            live: LiveTv::new(live, now),
            stack: Vec::new(),
            data,
            art: Art::offline(),
            art_dirty: None,
            trex_answered: Vec::new(),
            inbox: None,
            rx: None,
            session: None,
            play_fileinfo: String::new(),
            zap_list: Vec::new(),
            sfx: None,
            #[cfg(target_os = "linux")]
            input: None,
            gl: None,
            drm_display: None,
            audio,
            exit: None,
            last_minute: minute_now(),
            touched: [false; 4],
            epg_until: None,
            home_stale: false,
            idle,
            power_check: None,
            start_check: None,
            standbys: 0,
            latency: Vec::new(),
            search_stale: true,
            subtitle_notice_until: None,
            user_chose_subtitle: false,
            active_profile: ProfileId::DEFAULT,
            sample_store: None,
            up_next: None,
            advances: 0,
            loading: opts
                .loading
                .then(|| crate::boot::Loading::new(opts.loading_hold)),
            opts,
        };
        if shell.data.is_none() {
            shell.sample_store = Store::open_in_memory()
                .map_err(|e| eprintln!("ember: sample profiles: {e}"))
                .ok();
        }
        if let Some(st) = shell.store() {
            shell.active_profile = saved_profile(st);
        }
        shell.remap_all(now);
        shell.startup_gate(now);
        shell
    }

    /// "Who's watching?" over Home before anything else, when there is a choice to make or
    /// a PIN to enter (more than one profile, or the only one has a PIN). `--keys` then go
    /// to the picker; with a single profile without a PIN nothing changes.
    fn startup_gate(&mut self, now: Instant) {
        let list = self.profile_models();
        if list.len() > 1 || list.first().is_some_and(|p| p.has_pin) {
            eprintln!("ember: {} profiles: who's watching?", list.len());
            self.stack.push(Layer::Profiles(ProfilePicker::new(
                list,
                self.active_profile.0,
                true,
                now,
            )));
        }
    }

    /// Start the helper threads (art downloads, sync, sounds, remotes), apply `--keys` and
    /// `--play`. `gl` is the context's `get_proc_address`, needed for video.
    /// Pi KMS backend: register the DRM display for zero-copy `v4l2request-overlay` scanout.
    #[allow(dead_code)]
    pub fn set_drm_display(&mut self, drm: ember_player::DrmDisplay) {
        self.drm_display = Some(drm);
    }

    pub fn start(&mut self, inbox: Inbox, rx: Receiver<Msg>, gl: Option<ProcFn>) {
        let now = Instant::now();
        if let Some(d) = &self.data {
            let dir = d
                .cfg
                .art_dir()
                .parent()
                .map(|p| p.join("ui-art"))
                .unwrap_or_else(|| PathBuf::from("ui-art"));
            self.art = Art::start(dir, d.cfg.art_dir(), inbox.waker()).with_secrets(self.secrets());
            if !self.opts.no_sync && !self.opts.shot {
                let ib = inbox.clone();
                match SyncHandle::start(d.cfg.clone(), move |c| ib.send(Msg::Data(c))) {
                    Ok(s) => self.data.as_mut().unwrap().sync = Some(s),
                    Err(e) => eprintln!("ember: sync: {}", scrub(&e)),
                }
            }
        }
        if !self.opts.no_sfx && !self.opts.shot {
            let cfg = if self.opts.pi {
                ember_sfx::Config::pi()
            } else {
                ember_sfx::Config::default()
            };
            match Sfx::new(cfg) {
                Ok(s) => {
                    if self.loading.is_some() {
                        s.play(Sound::Intro);
                    }
                    self.sfx = Some(s);
                }
                Err(e) => eprintln!("ember: sounds off: {e}"),
            }
        }
        #[cfg(target_os = "linux")]
        if self.opts.remotes && !self.opts.shot {
            let ib = inbox.clone();
            let mut cfg = ember_input::Config::default();
            if !self.opts.cec {
                cfg.cec_device = None;
                eprintln!("ember: --no-cec: HDMI-CEC left alone");
            }
            match ember_input::Input::start_with(cfg, move |k| ib.key(k)) {
                Ok(i) => self.input = Some(i),
                Err(e) => eprintln!("ember: remotes: {e}"),
            }
        }
        #[cfg(target_os = "linux")]
        if self.input.is_some() {
            // ember-input asks the TV's power state ~5 s after claiming its address.
            self.start_check = Some((now + START_CHECK, 3));
        }
        self.inbox = Some(inbox);
        self.rx = Some(rx);
        self.gl = gl;
        self.remap_all(now);
        for k in std::mem::take(&mut self.opts.keys) {
            self.key(k, now);
        }
        if let Some(p) = self.opts.play.clone() {
            self.play_file(&p, now);
        }
    }

    /// Stop playback and the helper threads (sync waits for its current request).
    pub fn shutdown(&mut self) {
        self.session = None;
        self.up_next = None;
        #[cfg(target_os = "linux")]
        {
            self.input = None;
        }
        if let Some(d) = self.data.as_mut() {
            if let Some(s) = d.sync.take() {
                s.shutdown();
            }
        }
    }

    // ---- wakeups ----------------------------------------------------------------------

    /// Drain everything other threads sent. Call on every wakeup.
    pub fn pump(&mut self, now: Instant) -> Pump {
        let mut p = Pump::default();
        let msgs: Vec<Msg> = match &self.rx {
            Some(rx) => rx.try_iter().collect(),
            None => Vec::new(),
        };
        for m in msgs {
            match m {
                Msg::Key(k) => match crate::latency::take_received() {
                    None => p.dirty |= self.key(k, now),
                    Some((received, mhz)) => {
                        let pumped = Instant::now();
                        let dirty = self.key(k, now);
                        p.dirty |= dirty;
                        let at = self.where_tag();
                        if dirty {
                            self.latency.push(crate::latency::Mark {
                                key: k,
                                received,
                                mhz,
                                pumped,
                                handled: Instant::now(),
                                at,
                            });
                        } else {
                            eprintln!("latency: key={k:?} no redraw at={at}");
                        }
                    }
                },
                Msg::Shot(path) => {
                    p.shot = Some(path);
                    p.dirty = true;
                }
                Msg::Quit => self.exit = Some(Exit::Quit),
                Msg::Data(c) => p.dirty |= self.on_change(c, now),
                Msg::SubtitlesFound {
                    item,
                    added,
                    notice,
                    auto,
                } => {
                    self.subtitles_found(item, added, notice, auto, now);
                    p.dirty = true;
                }
            }
        }
        if self.art.poll() && self.art_dirty.is_none() {
            self.art_dirty = Some(now);
        }
        p.dirty |= self.settle_art(now);
        p.dirty |= self.pump_player(now);
        p.exit = self.exit;
        p
    }

    /// True while downloads that a screenshot should wait for are running.
    pub fn busy(&self) -> bool {
        self.art.pending() > 0 || self.art_dirty.is_some()
    }

    /// Work for an idle loop (nothing to draw, no flip in flight, no video): build the Trex
    /// search index once Home is up and after each catalogue sync, so the first search or
    /// filter keystroke doesn't pay it.
    pub fn idle(&mut self) {
        if !self.search_stale || self.loading.as_ref().is_some_and(|l| !l.done()) {
            return;
        }
        self.search_stale = false;
        if let Some(d) = &self.data {
            let t = Instant::now();
            match d.store.prepare_search() {
                Ok(()) if crate::latency::enabled() => eprintln!(
                    "latency: search index ready in {:.1} ms (idle)",
                    t.elapsed().as_secs_f64() * 1e3
                ),
                Ok(()) => {}
                Err(e) => eprintln!("ember: search index: {}", scrub(&e)),
            }
        }
    }

    /// Where the keys go now, for the latency log (and scripts that check they did not
    /// drift): the page, or the top layer with its focus / open picker.
    fn where_tag(&self) -> String {
        match self.stack.last() {
            Some(Layer::Info(s)) => format!("info:{:?}", s.focus()),
            Some(Layer::LiveGroup { .. }) => "livegroup".into(),
            Some(Layer::Keyboard(_)) => "keyboard".into(),
            Some(Layer::Settings(_)) => "settings".into(),
            Some(Layer::Profiles(_)) => "profiles".into(),
            Some(Layer::PinPad(_)) => "pinpad".into(),
            Some(Layer::Osd(o)) => {
                let button = match o.focus() {
                    ember_ui::osd::Focus::Button(i) => {
                        o.buttons().get(i).map_or("?".into(), |b| format!("{b:?}"))
                    }
                    ember_ui::osd::Focus::Bar => "Bar".into(),
                };
                match o.picker() {
                    Some((kind, row)) => format!("osd:{button}:{kind:?}:{row}"),
                    None => format!("osd:{button}"),
                }
            }
            None => {
                let page = format!("{:?}", self.page).to_lowercase();
                if self.menu.is_some() {
                    format!("{page}:menu")
                } else if self.page == Page::Trex && self.trex.picker_open() {
                    "trex:picker".into()
                } else {
                    page
                }
            }
        }
    }

    /// Keys handled since the last frame (`EMBER_LATENCY`): the next frame reflects them.
    pub fn take_latency(&mut self) -> Vec<crate::latency::Mark> {
        std::mem::take(&mut self.latency)
    }

    /// The playing session, for the backend to draw video and report swaps.
    pub fn session(&self) -> Option<&Session> {
        self.session.as_ref()
    }

    pub fn stats(&self) -> Option<String> {
        self.session.as_ref().map(|s| s.stats())
    }

    // ---- keys -------------------------------------------------------------------------

    /// One remote/keyboard press. True when a redraw is needed.
    pub fn key(&mut self, key: Key, now: Instant) -> bool {
        if let Some(l) = &self.loading {
            l.skip(now);
        }
        if self.idle.asleep() {
            // Turned on with the projector's own remote meanwhile: this key is a normal key.
            let on = self.display().power();
            if self.idle.power_report(on, now) {
                self.woke(now, "the projector reports it is on");
            }
        }
        self.start_check = None; // someone is here
        if key == Key::Power {
            return self.power_key(now);
        }
        if self.idle.key(now) {
            // The first key after standby only wakes the display: no focus move, no sound.
            eprintln!("ember: display: {key:?} wakes it (key swallowed)");
            self.display().wake();
            self.woke(now, "woken by a key");
            return true;
        }
        if matches!(key, Key::VolumeUp | Key::VolumeDown | Key::Mute) {
            return self.volume(key);
        }
        if key == Key::Home && self.session.is_some() {
            // Leaving the player for the menus always stops playback: no background audio.
            self.sound(Sound::Back);
            self.go_home(now);
            return true;
        }
        let top_is_modal = self.stack.last().is_some_and(|l| !l.is_page());
        let out = if top_is_modal {
            self.stack.last_mut().unwrap().screen_mut().key(key, now)
        } else if self.page == Page::Home && self.stack.is_empty() {
            if let (Some(i), Key::Ok) = (self.home.nav_focus(), key) {
                return self.select_menu(i, now);
            }
            self.home.key(key, now)
        } else if let Some(i) = self.menu {
            return self.menu_key(i, key, now);
        } else if let Some(top) = self.stack.last_mut() {
            top.screen_mut().key(key, now)
        } else {
            self.touched[self.page as usize] = true;
            match self.page {
                Page::Jellyfin => self.jellyfin.key(key, now),
                Page::Trex => self.trex.key(key, now),
                Page::Live => self.live.key(key, now),
                Page::Home => Outcome::Ignored,
            }
        };
        self.outcome(out, key, now)
    }

    // ---- display power ----------------------------------------------------------------

    /// CEC through the remotes' backend when it runs, else a log line.
    fn display(&self) -> &dyn DisplayPower {
        #[cfg(target_os = "linux")]
        if let Some(i) = &self.input {
            return i;
        }
        &LogOnly
    }

    /// True while the projector is in standby: the backends draw nothing (zero frames).
    pub fn asleep(&self) -> bool {
        self.idle.asleep()
    }

    /// The idle timer never runs while a video plays (paused included) or a final Settings
    /// action (Restart Ember) is pending.
    fn idle_blocked(&self) -> bool {
        self.session.is_some() || self.exit.is_some()
    }

    /// Projector and soundbar to standby: the timer ran out, or Settings → Turn off projector.
    fn standby(&mut self, why: &str) {
        if self.idle.sleep() {
            self.asleep_now(why);
        }
    }

    /// `Idle` has just gone asleep: send the standby, mute, stop the timers.
    fn asleep_now(&mut self, why: &str) {
        eprintln!("ember: display: {why} → standby");
        self.asleep_effects(true);
    }

    /// Asleep: send the standby (unless the display is off already), mute UI sounds, and only
    /// ask about the projector's power now and then (when CEC can tell).
    fn asleep_effects(&mut self, send: bool) {
        if send {
            self.standbys += 1;
            self.display().standby();
        }
        self.start_check = None;
        if let Some(s) = &self.sfx {
            s.set_muted(true);
        }
        self.power_check =
            crate::idle::first_power_check(self.display(), Instant::now(), POWER_CHECK);
    }

    /// Asleep was cleared (`Idle` already knows): timers and sounds back.
    fn woke(&mut self, now: Instant, why: &str) {
        eprintln!("ember: display: {why} → awake");
        self.power_check = None;
        self.home.rearm(now);
        // Playback owns the mute while a session runs.
        if self.session.is_none() {
            if let Some(s) = &self.sfx {
                s.set_muted(false);
            }
        }
    }

    fn sound(&self, s: Sound) {
        if let Some(sfx) = &self.sfx {
            sfx.play(s);
        }
    }

    fn outcome(&mut self, out: Outcome, key: Key, now: Instant) -> bool {
        let click = if is_arrow(key) {
            Sound::Cursor
        } else {
            Sound::Click
        };
        match out {
            Outcome::Changed => {
                self.sound(click);
                self.after_page_key(now);
                true
            }
            Outcome::Consumed => {
                self.after_page_key(now);
                false
            }
            Outcome::Ignored => self.ignored(key, now),
            Outcome::Back => {
                self.sound(Sound::Back);
                self.pop(now);
                true
            }
            Outcome::Open(route) => {
                self.sound(Sound::Click);
                self.open(route, now);
                true
            }
            Outcome::Play(req) => {
                self.sound(Sound::Click);
                self.play(req, now);
                true
            }
            Outcome::Command(cmd) => {
                if !matches!(cmd, Command::Search(_)) && self.session.is_none() {
                    self.sound(click);
                }
                self.command(cmd, now);
                true
            }
        }
    }

    /// Trex asks for result pages after keys move its wall.
    fn after_page_key(&mut self, now: Instant) {
        if self.page == Page::Trex {
            self.answer_trex(now);
        }
    }

    /// A key no screen wanted: the shell's own navigation.
    fn ignored(&mut self, key: Key, now: Instant) -> bool {
        let playing = self
            .stack
            .last()
            .is_some_and(|l| matches!(l, Layer::Osd(_)));
        if playing {
            return false;
        }
        let top_is_modal = self.stack.last().is_some_and(|l| !l.is_page());
        match key {
            Key::Home => {
                self.go_home(now);
                self.sound(Sound::Back);
                true
            }
            Key::Menu if !top_is_modal => {
                self.sound(Sound::Click);
                self.open(Route::Settings, now);
                true
            }
            // Top edge of a page (or of the Live group grid): the top menu takes focus.
            Key::Up | Key::Back if !top_is_modal && self.page != Page::Home => {
                self.menu = Some(self.page as usize);
                self.sound(Sound::Cursor);
                true
            }
            _ => false,
        }
    }

    fn menu_key(&mut self, i: usize, key: Key, now: Instant) -> bool {
        let moved = |s: &mut Shell, j: usize| {
            s.menu = Some(j);
            s.sound(Sound::Cursor);
            true
        };
        match key {
            Key::Left if i > 0 => moved(self, i - 1),
            Key::Right if i < NAV_GEAR => moved(self, i + 1),
            Key::Down => {
                self.menu = None;
                self.sound(Sound::Cursor);
                true
            }
            Key::Ok => self.select_menu(i, now),
            Key::Back | Key::Home => {
                self.sound(Sound::Back);
                self.go_home(now);
                true
            }
            Key::Menu => self.select_menu(NAV_GEAR, now),
            _ => false,
        }
    }

    /// OK on top-menu entry `i`: switch page, or open the settings modal.
    fn select_menu(&mut self, i: usize, now: Instant) -> bool {
        self.sound(Sound::Click);
        if i == NAV_GEAR {
            self.open(Route::Settings, now);
            return true;
        }
        // A page switch leaves the player too.
        self.stop_playback(now);
        self.stack.clear();
        let page = match i {
            1 => Page::Jellyfin,
            2 => Page::Trex,
            3 => Page::Live,
            _ => Page::Home,
        };
        if page == Page::Home {
            self.go_home(now);
            return true;
        }
        if page != self.page {
            self.page = page;
            self.remap_page(now);
        }
        self.menu = Some(i);
        true
    }

    fn go_home(&mut self, now: Instant) {
        self.stop_playback(now);
        self.stack.clear();
        self.page = Page::Home;
        self.menu = None;
        if self.home_stale {
            self.remap_home(now);
        }
        self.home.focus_home(now);
    }

    /// The remote's power button: awake → the same as Settings → Turn off projector (playback
    /// stops first, saving the position); asleep → wake the display (the key does nothing else).
    fn power_key(&mut self, now: Instant) -> bool {
        if self.idle.key(now) {
            eprintln!("ember: display: Power wakes it");
            self.display().wake();
            self.woke(now, "woken by the power key");
        } else {
            if self.session.is_some() {
                self.stop_playback(now);
            }
            self.standby("power key");
        }
        true
    }

    /// Volume keys, on every screen. The soundbar (HDMI-CEC audio system) owns the volume: AC-3 /
    /// E-AC-3 passthrough can't be scaled by the player, and the menus have nothing to scale.
    /// Only when no audio system answers on the bus does the player's own volume change.
    fn volume(&mut self, key: Key) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(i) = &self.input {
            i.volume(match key {
                Key::VolumeUp => ember_input::Volume::Up,
                Key::VolumeDown => ember_input::Volume::Down,
                _ => ember_input::Volume::Mute,
            });
            if i.audio_system() != Some(false) {
                return false;
            }
        }
        let Some(s) = self.session.as_mut() else {
            return false;
        };
        let snap = s.snapshot().clone();
        let p = s.player();
        let r = match key {
            Key::VolumeUp => p.set_volume(snap.volume + 5.0),
            Key::VolumeDown => p.set_volume(snap.volume - 5.0),
            _ => p.set_mute(!snap.muted),
        };
        if let Err(e) = r {
            eprintln!("ember: volume: {e}");
        }
        false
    }

    // ---- navigation -------------------------------------------------------------------

    fn pop(&mut self, now: Instant) {
        if matches!(self.stack.last(), Some(Layer::Osd(_))) {
            // The OSD never asks for this, but leaving it must stop playback whatever asks.
            self.stop_playback(now);
            return;
        }
        if self.stack.pop().is_some() {
            // What is uncovered may have changed underneath (watched, My List).
            match self.stack.last() {
                Some(Layer::Info(_)) => self.refresh_info(now, true),
                None if self.page == Page::Home && self.home_stale => self.remap_home(now),
                _ => {}
            }
        }
    }

    fn open(&mut self, route: Route, now: Instant) {
        match route {
            Route::Info(item) => {
                if let Some(s) = self.info_screen(&item, now) {
                    self.stack.push(Layer::Info(Box::new(s)));
                }
            }
            Route::LiveGroup(name) => {
                let model = match &self.data {
                    Some(d) => {
                        let id = map::live_group_id(&d.store, &name)
                            .unwrap_or_else(|e| {
                                eprintln!("ember: live groups: {}", scrub(&e));
                                None
                            })
                            .unwrap_or_default();
                        let m = map::live_group(&d.store, &id, &name, &mut self.art)
                            .unwrap_or_else(|e| {
                                eprintln!("ember: live channels: {}", scrub(&e));
                                Default::default()
                            });
                        (id, m)
                    }
                    None => (
                        name.clone(),
                        ember_ui::live::sample_group_model(&self.opts.sample_dir),
                    ),
                };
                let (id, model) = model;
                self.menu = None;
                self.stack.push(Layer::LiveGroup {
                    screen: LiveGroup::new(model, now),
                    id,
                    name,
                });
            }
            Route::Keyboard { title, text } => {
                self.stack
                    .push(Layer::Keyboard(Keyboard::new(&title, &text, true)));
            }
            Route::Settings => {
                if self.stack.iter().any(|l| matches!(l, Layer::Settings(_))) {
                    return;
                }
                let profiles = self.profile_models();
                let model = SettingsModel {
                    audio: self.audio,
                    info: self.system_info(),
                    profile: self.active_model(&profiles),
                    profiles,
                };
                self.stack.push(Layer::Settings(Settings::new(model, now)));
            }
            Route::Profiles { gate } => {
                let list = self.profile_models();
                let picker = ProfilePicker::new(list, self.active_profile.0, gate, now);
                self.stack.push(Layer::Profiles(picker));
            }
            Route::PinPad { purpose, name } => {
                self.stack
                    .push(Layer::PinPad(PinPad::new(purpose, &name, now)));
            }
            Route::ProfileName { profile, text } => {
                self.stack
                    .push(Layer::Keyboard(Keyboard::profile_name(profile, &text)));
            }
        }
    }

    fn system_info(&self) -> ember_ui::settings::SystemInfo {
        let (last, running) = match &self.data {
            Some(d) => {
                let st = d.sync.as_ref().map(|s| s.status()).unwrap_or_default();
                (
                    st.last_full.or_else(|| d.store.last_sync().ok().flatten()),
                    st.running,
                )
            }
            None => (None, false),
        };
        system::info(last, running)
    }

    fn info_screen(&mut self, item: &ItemRef, now: Instant) -> Option<InfoScreen> {
        let view = match &self.data {
            Some(d) => match map::info(&d.store, self.active_profile, item, &mut self.art) {
                Ok(Some((view, stale))) => {
                    if stale {
                        if let (Some(s), Some(r)) = (&d.sync, map::data_ref(item)) {
                            s.fetch_details(r);
                        }
                    }
                    view
                }
                Ok(None) => {
                    eprintln!("ember: no details for {}:{:?}", item.id, item.kind);
                    return None;
                }
                Err(e) => {
                    eprintln!("ember: details: {}", scrub(&e));
                    return None;
                }
            },
            None => {
                let dir = &self.opts.sample_dir;
                let mut v = if item.kind == Kind::Show {
                    ember_ui::info::sample_show_view(dir)
                } else {
                    ember_ui::info::sample_movie_view(dir)
                };
                v.item = item.clone();
                v
            }
        };
        let mut s = InfoScreen::new(view, now);
        let (h, m) = local_hm();
        s.set_clock(h, m);
        Some(s)
    }

    /// Re-read the Info page on top of the stack. `force` rebuilds it even if the user has
    /// moved focus (after playback, when its resume point changed).
    fn refresh_info(&mut self, now: Instant, force: bool) {
        let Some(Layer::Info(cur)) = self.stack.last() else {
            return;
        };
        let item = cur.view().item.clone();
        let focus = cur.focus();
        let Some(fresh) = self.info_screen(&item, now) else {
            return;
        };
        if fresh.view() == cur_view(self.stack.last()) {
            return;
        }
        // A forced rebuild (after playback) resets focus; otherwise keep it where it is, so
        // downloaded art and Trakt cast land even after the owner has moved (e.g. to Cast).
        if force || fresh.focus() == focus {
            *self.stack.last_mut().unwrap() = Layer::Info(Box::new(fresh));
        } else if let Some(Layer::Info(cur)) = self.stack.last_mut() {
            cur.set_view(fresh.view().clone(), now);
        }
    }

    // ---- commands ---------------------------------------------------------------------

    fn command(&mut self, cmd: Command, now: Instant) {
        match cmd {
            Command::SetWatched { item, watched } => self.set_watched(&item, watched, now),
            Command::SetMyList { item, on } => {
                self.home_stale = true;
                if let (Some(d), Some(r)) = (self.data.as_mut(), map::data_ref(&item)) {
                    match d.store.toggle_my_list(self.active_profile, &r) {
                        Ok(state) if state != on => {
                            let _ = d.store.toggle_my_list(self.active_profile, &r);
                        }
                        Ok(_) => {}
                        Err(e) => eprintln!("ember: my list: {}", scrub(&e)),
                    }
                }
            }
            Command::Search(text) => {
                self.trex.set_query(&text, now);
                self.trex_answered.clear();
                self.answer_trex(now);
            }
            Command::RefreshLibrary => {
                match self.data.as_ref().and_then(|d| d.sync.as_ref()) {
                    Some(s) => s.refresh_all(),
                    None => eprintln!("ember: refresh: sync is not running"),
                }
                self.pop_settings();
            }
            Command::SetAudioOutput(a) => {
                self.audio = a;
                if let Some(d) = &self.data {
                    let _ = d.store.set_meta("audio_output", audio_name(a));
                }
                if let Some(s) = self.session.as_mut() {
                    if let Err(e) = s.player().set_audio_output(playback::ui_audio(a)) {
                        eprintln!("ember: audio output: {}", scrub(&e));
                    }
                }
            }
            Command::DisplayStandby => {
                self.pop_settings();
                self.standby("Turn off projector");
            }
            Command::Reboot | Command::PowerOff | Command::RestartEmber => {
                self.pop_settings();
                if self.opts.no_power {
                    eprintln!("ember: --no-power: {cmd:?} not carried out");
                    return;
                }
                eprintln!("ember: {cmd:?}");
                match cmd {
                    Command::Reboot => system::power(system::Power::Reboot),
                    Command::PowerOff => system::power(system::Power::PowerOff),
                    _ => self.exit = Some(Exit::Restart),
                }
            }
            Command::TogglePause => self.with_player(|p| p.toggle_pause()),
            Command::SeekRelative(d) => self.with_player(|p| p.seek_relative(d)),
            Command::SetAudioTrack(id) => self.with_player(|p| p.set_aid(Some(id))),
            Command::SetSubtitleTrack(id) => {
                self.user_chose_subtitle = true;
                self.with_player(|p| p.set_sid(id));
            }
            Command::Stop => self.stop_playback(now),
            Command::ZapChannel(item) => self.zap(item, now),
            Command::FindSubtitles => self.find_subtitles_inner(now, false),
            // Never logged with {cmd:?}: SubmitPin carries PINs.
            Command::SelectProfile(id) => self.select_profile(ProfileId(id), now),
            Command::SubmitPin {
                purpose,
                current,
                new,
            } => self.submit_pin(purpose, current.as_deref(), new.as_deref(), now),
            Command::CreateProfile { name } => self.save_profile_name(None, &name),
            Command::RenameProfile { id, name } => {
                self.save_profile_name(Some(ProfileId(id)), &name)
            }
            Command::SetProfileColor { id, color } => {
                if let Some(st) = self.store_mut() {
                    if let Err(e) = st.set_profile_color(ProfileId(id), color) {
                        eprintln!("ember: profile colour: {}", scrub(&e));
                    }
                }
            }
            Command::SetAutoplay { id, on } => {
                if let Some(st) = self.store_mut() {
                    if let Err(e) = st.set_profile_autoplay(ProfileId(id), on) {
                        eprintln!("ember: profile autoplay: {}", scrub(&e));
                    }
                }
            }
            Command::SetSubtitleLang { id, lang } => {
                if let Some(parsed) = SubtitleLang::parse(&lang) {
                    if let Some(st) = self.store_mut() {
                        if let Err(e) = st.set_profile_subtitle_lang(ProfileId(id), parsed) {
                            eprintln!("ember: profile subtitle lang: {}", scrub(&e));
                        }
                    }
                }
            }
            Command::DeleteProfile(id) => self.delete_profile(ProfileId(id), now),
            Command::PlayNext => self.play_next(now),
            Command::CancelUpNext => {
                if let Some(u) = self.up_next.as_mut() {
                    u.clock.cancel();
                }
                if let Some(o) = self.osd_mut() {
                    o.update(|st| st.up_next = None);
                }
            }
        }
    }

    // ---- profiles ---------------------------------------------------------------------

    /// The data store, or `--sample`'s in-memory profiles store.
    fn store(&self) -> Option<&Store> {
        match &self.data {
            Some(d) => Some(&d.store),
            None => self.sample_store.as_ref(),
        }
    }

    fn store_mut(&mut self) -> Option<&mut Store> {
        match &mut self.data {
            Some(d) => Some(&mut d.store),
            None => self.sample_store.as_mut(),
        }
    }

    /// Every profile, in picker order (profile 1 alone when there is no store).
    fn profile_models(&self) -> Vec<ProfileModel> {
        let list = match self.store().map(|st| st.profiles()) {
            Some(Ok(l)) => l.iter().map(profile_model).collect(),
            Some(Err(e)) => {
                eprintln!("ember: profiles: {}", scrub(&e));
                Vec::new()
            }
            None => Vec::new(),
        };
        if list.is_empty() {
            vec![ProfileModel::default()]
        } else {
            list
        }
    }

    fn active_model(&self, list: &[ProfileModel]) -> ProfileModel {
        list.iter()
            .find(|p| p.id == self.active_profile.0)
            .cloned()
            .unwrap_or_default()
    }

    /// Settings and an open picker show the store's profiles again (after a rename, a PIN,
    /// a new profile, a delete).
    fn refresh_profiles(&mut self) {
        let list = self.profile_models();
        let active = self.active_model(&list);
        for l in &mut self.stack {
            match l {
                Layer::Settings(s) => s.set_profiles(active.clone(), list.clone()),
                Layer::Profiles(p) => p.set_profiles(list.clone()),
                _ => {}
            }
        }
    }

    /// The picker's OK on a profile. One with a PIN (a stale picker) asks for it first.
    fn select_profile(&mut self, id: ProfileId, now: Instant) {
        match self.store().map(|st| st.profile(id)) {
            Some(Ok(Some(p))) if p.has_pin => self.open(
                Route::PinPad {
                    purpose: PinPurpose::Unlock { profile: id.0 },
                    name: p.name,
                },
                now,
            ),
            Some(Ok(Some(_))) => self.switch_profile(id, now),
            Some(Ok(None)) => {
                eprintln!("ember: profile {id} is gone");
                self.refresh_profiles();
            }
            Some(Err(e)) => eprintln!("ember: profile: {}", scrub(&e)),
            None => {}
        }
    }

    /// Make `id` the active profile and remember it. Everything on screen showed the
    /// previous profile's history and My List: close every layer (picker, Settings, Info),
    /// rebuild the pages from scratch and land on Home.
    fn switch_profile(&mut self, id: ProfileId, now: Instant) {
        self.active_profile = id;
        if let Some(st) = self.store() {
            if let Err(e) = st.set_meta("active_profile", &id.0.to_string()) {
                eprintln!("ember: active profile: {}", scrub(&e));
            }
        }
        eprintln!("ember: profile {id} active");
        self.stop_playback(now);
        self.stack.clear();
        self.page = Page::Home;
        self.menu = None;
        self.touched = [false; 4];
        self.trex_answered.clear();
        self.remap_all(now);
        self.home.focus_home(now);
    }

    /// A finished PIN pad entry: verify the current PIN where the profile has one, then
    /// unlock / store / clear. Wrong → the pad shakes and starts over. PINs are never logged.
    fn submit_pin(
        &mut self,
        purpose: PinPurpose,
        current: Option<&str>,
        new: Option<&str>,
        now: Instant,
    ) {
        let id = ProfileId(purpose.profile());
        let Some(st) = self.store_mut() else {
            self.pop_layer(|l| matches!(l, Layer::PinPad(_)));
            return;
        };
        // True for a profile without a PIN (Set: nothing to verify).
        match st.check_profile_pin(id, current.unwrap_or("")) {
            Ok(true) => {}
            Ok(false) => return self.reject_pin("Wrong PIN", now),
            Err(e) => {
                eprintln!("ember: PIN check: {}", scrub(&e));
                return self.reject_pin("Profile not found", now);
            }
        }
        let saved = match (purpose, new) {
            (PinPurpose::Unlock { .. }, _) => Ok(()),
            (PinPurpose::Set { .. } | PinPurpose::Change { .. }, Some(pin)) => {
                st.set_profile_pin(id, Some(pin))
            }
            (PinPurpose::Set { .. } | PinPurpose::Change { .. }, None) => {
                return self.reject_pin("Enter a new PIN", now);
            }
            (PinPurpose::Remove { .. }, _) => st.set_profile_pin(id, None),
        };
        if let Err(e) = saved {
            let msg = match ProfileError::of(&e) {
                Some(ProfileError::InvalidPin) => "PIN must be 4 digits",
                _ => "Could not save the PIN",
            };
            eprintln!("ember: PIN: {}", scrub(&e));
            return self.reject_pin(msg, now);
        }
        self.pop_layer(|l| matches!(l, Layer::PinPad(_)));
        match purpose {
            PinPurpose::Unlock { .. } => self.switch_profile(id, now),
            _ => self.refresh_profiles(),
        }
    }

    fn reject_pin(&mut self, msg: &str, now: Instant) {
        if let Some(Layer::PinPad(p)) = self
            .stack
            .iter_mut()
            .rev()
            .find(|l| matches!(l, Layer::PinPad(_)))
        {
            p.reject(msg, now);
        }
    }

    /// The profile-name keyboard's Save: a new profile (`id` None, next palette colour) or a
    /// rename. The first letter is capitalised. A name the store refuses keeps the keyboard
    /// open (there is no message line on it; the reason goes to the log).
    fn save_profile_name(&mut self, id: Option<ProfileId>, name: &str) {
        let name = capitalise(name);
        let color = next_color(&self.profile_models());
        let Some(st) = self.store_mut() else { return };
        let saved = match id {
            Some(id) => st.rename_profile(id, &name),
            None => st.create_profile(&name, color).map(|p| {
                eprintln!("ember: profile {} added", p.id);
            }),
        };
        match saved {
            Ok(()) => {
                self.pop_layer(|l| matches!(l, Layer::Keyboard(_)));
                self.refresh_profiles();
            }
            Err(e) => match ProfileError::of(&e) {
                Some(pe) => eprintln!("ember: profile name refused: {pe}"),
                None => eprintln!("ember: profile name: {}", scrub(&e)),
            },
        }
    }

    /// Settings → Delete profile. Deleting the active profile switches to profile 1 (its
    /// PIN, if it has one, is asked for through the startup picker).
    fn delete_profile(&mut self, id: ProfileId, now: Instant) {
        let Some(st) = self.store_mut() else { return };
        if let Err(e) = st.delete_profile(id) {
            eprintln!("ember: delete profile: {}", scrub(&e));
            self.refresh_profiles();
            return;
        }
        eprintln!("ember: profile {id} deleted");
        if id != self.active_profile {
            self.refresh_profiles();
            return;
        }
        // Profile 1 always exists and cannot be deleted.
        self.switch_profile(ProfileId::DEFAULT, now);
        let owner_locked = self
            .store()
            .and_then(|st| st.profile(ProfileId::DEFAULT).ok().flatten())
            .is_some_and(|p| p.has_pin);
        if owner_locked {
            self.open(Route::Profiles { gate: true }, now);
        }
    }

    /// Remove the topmost layer `f` matches.
    fn pop_layer(&mut self, f: impl Fn(&Layer) -> bool) {
        if let Some(i) = self.stack.iter().rposition(f) {
            self.stack.remove(i);
        }
    }

    /// Active profile's default subtitle language (`En` if unavailable).
    fn active_subtitle_lang(&self) -> SubtitleLang {
        self.store()
            .and_then(|st| st.profile(self.active_profile).ok().flatten())
            .map(|p| p.subtitle_lang)
            .unwrap_or_default()
    }

    /// The OSD's "Find subtitles" (when `auto == false`) or automatic playback-start search
    /// (when `auto == true`). A Jellyfin item asks Bazarr first; when Bazarr adds nothing
    /// (or cannot be asked), OpenSubtitles is searched by IMDb ID (Trex items always use it).
    /// The search runs on a background thread; the result comes back as `Msg::SubtitlesFound`.
    /// Playback is never touched here.
    fn find_subtitles_inner(&mut self, now: Instant, auto: bool) {
        let Some(ui_item) = self.session.as_ref().and_then(|s| match &s.what {
            What::Vod(item) => Some(item.clone()),
            _ => None,
        }) else {
            return;
        };
        let Some(data_ref) = map::data_ref(&ui_item) else {
            return;
        };
        let Some(inbox) = self.inbox.clone() else {
            return;
        };
        let Some(d) = self.data.as_ref() else {
            return;
        };
        let bazarr_target = if data_ref.source == ember_data::model::Source::Jellyfin {
            d.store.bazarr_target(&data_ref).ok().flatten()
        } else {
            None
        };
        let sub_lookup = match d.store.subtitle_lookup(&data_ref) {
            Ok(lookup) => lookup,
            Err(e) => {
                eprintln!("ember: subtitles: {}", d.cfg.scrub(&e.to_string()));
                None
            }
        };
        let preferred_lang = self.active_subtitle_lang();
        let (bazarr, jf, mdb) = (d.bazarr.clone(), d.jf.clone(), d.mdb.clone());
        let cfg = d.cfg.clone();
        let mut languages = vec![preferred_lang.as_str().to_string()];
        for l in &cfg.bazarr.languages {
            let code = l.trim().to_ascii_lowercase();
            if !code.is_empty() && !languages.contains(&code) {
                languages.push(code);
            }
        }

        if bazarr_target.is_none() && sub_lookup.is_none() {
            if !auto {
                self.subtitle_notice_now("Item not found in library".into(), now);
            }
            return;
        }
        // Bazarr needs all three pieces; without them only OpenSubtitles can search.
        let via_bazarr = bazarr.is_some() && jf.is_some() && bazarr_target.is_some();
        if !via_bazarr && sub_lookup.is_none() {
            if !auto {
                self.subtitle_notice_now("Subtitle search is not configured".into(), now);
            }
            return;
        }

        if !auto {
            if let Some(o) = self.osd_mut() {
                o.update(|st| {
                    st.finding_subtitles = true;
                    st.subtitle_notice = "Searching for subtitles…".into();
                });
            }
            self.subtitle_notice_until = None;
        }

        let worker_inbox = inbox.clone();
        let item = ui_item.clone();
        let spawned = std::thread::Builder::new()
            .name("ember-bazarr".into())
            .spawn(move || {
                let (added, notice) = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt.block_on(async {
                        // Step A: Bazarr, for a Jellyfin item it has a target for.
                        let mut bazarr_notice: Option<String> = None;
                        if let (Some(b), Some(j), Some(bt)) = (&bazarr, &jf, &bazarr_target) {
                            match find_subtitles_via_bazarr_for(
                                b,
                                j,
                                &data_ref.id,
                                bt,
                                Some(preferred_lang.as_str()),
                            )
                            .await
                            {
                                Ok(outcome) if !outcome.added.is_empty() => {
                                    let urls = outcome
                                        .added
                                        .iter()
                                        .map(|s| {
                                            (
                                                j.subtitle_url(&data_ref.id, s.index, "srt"),
                                                preferred_lang.matches_track(&s.lang, &s.title),
                                            )
                                        })
                                        .collect();
                                    return (urls, subtitle_notice(&outcome));
                                }
                                Ok(outcome) => bazarr_notice = Some(subtitle_notice(&outcome)),
                                Err(e) => {
                                    bazarr_notice = Some(format!(
                                        "Subtitle search failed: {}",
                                        cfg.scrub(&e.to_string())
                                    ));
                                }
                            }
                        }

                        // Step B: OpenSubtitles by IMDb ID.
                        let Some(lookup) = sub_lookup else {
                            return (
                                Vec::new(),
                                bazarr_notice.unwrap_or_else(|| "No subtitles found".into()),
                            );
                        };
                        let imdb_id = match lookup.imdb.clone() {
                            Some(id) => Some(id),
                            None => match (&mdb, &lookup.tmdb) {
                                (Some(m), Some(tmdb)) => {
                                    m.resolve_imdb(lookup.kind, tmdb).await.ok().flatten()
                                }
                                _ => None,
                            },
                        };
                        let Some(imdb_id) = imdb_id else {
                            return (
                                Vec::new(),
                                bazarr_notice
                                    .unwrap_or_else(|| "No IMDb ID found for subtitles".into()),
                            );
                        };
                        let os = OpenSubtitles::new(ember_data::clients::http_client());
                        let found = match (lookup.kind, lookup.season, lookup.episode) {
                            (ember_data::model::Kind::Episode, Some(season), Some(episode)) => {
                                os.search_episode(&imdb_id, season, episode, &languages)
                                    .await
                            }
                            (ember_data::model::Kind::Episode, _, _) => {
                                return (Vec::new(), "No episode info for subtitles".into());
                            }
                            _ => os.search_movie(&imdb_id, &languages).await,
                        };
                        match found {
                            Ok(subs) => {
                                let notice = match subs.as_slice() {
                                    [] => "No subtitles found".into(),
                                    [s] => format!("Added {} subtitle", s.title),
                                    many => format!("Added {} subtitles", many.len()),
                                };
                                let urls = subs
                                    .iter()
                                    .map(|s| {
                                        (
                                            s.url.clone(),
                                            preferred_lang.matches_track(&s.lang, &s.title),
                                        )
                                    })
                                    .collect();
                                (urls, notice)
                            }
                            Err(e) => (
                                Vec::new(),
                                format!("Subtitle search failed: {}", cfg.scrub(&e.to_string())),
                            ),
                        }
                    }),
                    Err(e) => (Vec::new(), format!("Subtitle search failed: {e}")),
                };
                worker_inbox.send(Msg::SubtitlesFound {
                    item,
                    added,
                    notice,
                    auto,
                });
            });
        if let Err(e) = spawned {
            inbox.send(Msg::SubtitlesFound {
                item: ui_item,
                added: Vec::new(),
                notice: format!("Subtitle search failed: {e}"),
                auto,
            });
        }
    }

    /// A subtitle search result arrived: if the same item is still playing, add its subtitle
    /// tracks. In automatic mode, only a track matching the profile's default language is
    /// selected (and only if the user hasn't manually chosen a subtitle track); non-matching
    /// tracks are added as cached so subtitles stay off.
    fn subtitles_found(
        &mut self,
        item: ItemRef,
        added: Vec<(String, bool)>,
        notice: String,
        auto: bool,
        now: Instant,
    ) {
        let playing = matches!(
            self.session.as_ref().map(|s| &s.what),
            Some(What::Vod(cur)) if *cur == item
        );
        if !playing {
            // Stopped, or another item is playing now: its OSD is not this search's.
            return;
        }
        let select_idx = if auto {
            if self.user_chose_subtitle {
                None
            } else {
                added.iter().position(|(_, matches)| *matches)
            }
        } else {
            added
                .iter()
                .position(|(_, matches)| *matches)
                .or((!added.is_empty()).then_some(0))
        };
        if !auto || select_idx.is_some() {
            self.subtitle_notice_now(notice, now);
        }
        if let Some(s) = self.session.as_mut() {
            // Add non-selected tracks first as cached, then the selected track last.
            for (i, (url, _)) in added.iter().enumerate() {
                if Some(i) == select_idx {
                    continue;
                }
                if let Err(e) = s.player().add_external_sub_mode(url, false) {
                    eprintln!("ember: subtitles: {}", scrub(e.to_string()));
                }
            }
            if let Some(i) = select_idx {
                if let Err(e) = s.player().add_external_sub_mode(&added[i].0, true) {
                    eprintln!("ember: subtitles: {}", scrub(e.to_string()));
                }
            }
        }
    }

    /// Show a subtitle notice in the OSD and clear it after `SUBTITLE_NOTICE`.
    fn subtitle_notice_now(&mut self, notice: String, now: Instant) {
        if let Some(o) = self.osd_mut() {
            o.update(|st| {
                st.finding_subtitles = false;
                st.subtitle_notice = notice;
            });
        }
        self.subtitle_notice_until = Some(now + SUBTITLE_NOTICE);
    }

    fn pop_settings(&mut self) {
        self.pop_layer(|l| matches!(l, Layer::Settings(_)));
    }

    fn with_player(
        &mut self,
        f: impl FnOnce(&mut ember_player::Player) -> ember_player::Result<()>,
    ) {
        if let Some(s) = self.session.as_mut() {
            if let Err(e) = f(s.player()) {
                let e = self.scrub(&e.to_string());
                eprintln!("ember: player: {e}");
            }
        }
    }

    fn set_watched(&mut self, item: &ItemRef, watched: bool, now: Instant) {
        self.home_stale = true;
        let Some(d) = self.data.as_mut() else { return };
        let Some(r) = map::data_ref(item) else { return };
        if let Err(e) = d.store.mark_watched(self.active_profile, &r, watched) {
            eprintln!("ember: mark watched: {}", scrub(&e));
        }
        // Jellyfin's own played state belongs to the owner profile (1) only.
        if item.source == Source::Jellyfin && self.active_profile == ProfileId::DEFAULT {
            if self.opts.no_report {
                eprintln!("ember: --no-report: watched state not sent to Jellyfin");
            } else if let Some(s) = &d.sync {
                s.mark_watched(r, watched);
            }
        }
        // Home re-reads when it is shown again (`home_stale`), not on this key press.
        if self.page != Page::Home {
            self.remap_page(now);
        }
    }

    // ---- playback ---------------------------------------------------------------------

    fn profile(&self) -> Profile {
        if self.opts.pi {
            Profile::Pi
        } else {
            Profile::Desktop
        }
    }

    fn play(&mut self, req: PlayRequest, now: Instant) {
        if req.item.source == Source::Live {
            // The quick list in the OSD: the grid the channel was picked from.
            self.zap_list = match self.stack.last() {
                Some(Layer::LiveGroup { id, name, .. }) => self.group_channels(id, name),
                _ => self.live_favourites(),
            };
        }
        let Some(d) = &self.data else {
            eprintln!("ember: sample library: nothing to play (use --play FILE)");
            return;
        };
        let mut state = PlaybackState::default();
        let (load, what, duration, next) = match req.item.source {
            Source::Live => {
                let Some(xt) = &d.xt else {
                    eprintln!("ember: live TV: Xtream is not configured");
                    return;
                };
                let url = xt.stream_url(StreamKind::Live, &req.item.id, "");
                let on_now = req
                    .item
                    .id
                    .parse()
                    .ok()
                    .and_then(|sid| map::on_now(&d.store, sid));
                live_state(&mut state, &self.zap_list, &req.item.id, on_now);
                (
                    LoadRequest::new(url).live(),
                    What::Live(req.item.clone()),
                    0.0,
                    None,
                )
            }
            Source::Jellyfin | Source::Trex => {
                let Some(r) = map::data_ref(&req.item) else {
                    return;
                };
                let target = match d.store.play_target(self.active_profile, &r) {
                    Ok(Some(t)) => t,
                    Ok(None) => {
                        eprintln!("ember: nothing to play for {}", req.item.id);
                        return;
                    }
                    Err(e) => {
                        eprintln!("ember: play: {}", self.scrub(&e.to_string()));
                        return;
                    }
                };
                let url_req = match target.item.source {
                    ember_data::model::Source::Jellyfin => {
                        let Some(jf) = &d.jf else {
                            eprintln!("ember: Jellyfin is not configured");
                            return;
                        };
                        LoadRequest::new(jf.stream_url(&target.item.id))
                            .header("Authorization", jf.auth_header())
                    }
                    ember_data::model::Source::Trex => {
                        let Some(xt) = &d.xt else {
                            eprintln!("ember: Trex is not configured");
                            return;
                        };
                        LoadRequest::new(xt.vod_url(target.item.kind, &target.item.id, &target.ext))
                    }
                };
                let resume = req
                    .resume
                    .or((target.resume_secs > 0).then_some(target.resume_secs as f64));
                let url_req = match resume {
                    Some(s) if s > 0.0 => url_req.start(s),
                    _ => url_req,
                };
                let preferred_sub = d
                    .store
                    .profile(self.active_profile)
                    .ok()
                    .flatten()
                    .map(|p| p.subtitle_lang)
                    .unwrap_or_default();
                let url_req = url_req.subtitle_lang(preferred_sub.mpv_slang());
                let details = d
                    .store
                    .details(self.active_profile, &target.item)
                    .ok()
                    .flatten();
                state.title = target.title.clone();
                state.can_find_subtitles = matches!(
                    target.item.kind,
                    ember_data::model::Kind::Movie | ember_data::model::Kind::Episode
                );
                if let Some(det) = &details {
                    if target.item.kind == ember_data::model::Kind::Episode {
                        state.subtitle = det.meta.clone();
                        if !det.title.is_empty() && det.title != target.title {
                            state.subtitle = format!("{} · {}", det.meta, det.title);
                        }
                    } else {
                        state.subtitle = det.meta.clone();
                    }
                }
                self.play_fileinfo = details.map(|x| x.fileinfo).unwrap_or_default();
                // Up next: from the episode that plays (a show resolves to one above).
                let next = match d.store.next_episode(&target.item) {
                    Ok(Some(n)) => {
                        let autoplay = d
                            .store
                            .profile(self.active_profile)
                            .ok()
                            .flatten()
                            .is_none_or(|p| p.autoplay);
                        Some((n, autoplay))
                    }
                    Ok(None) => None,
                    Err(e) => {
                        eprintln!("ember: next episode: {}", self.scrub(&e.to_string()));
                        None
                    }
                };
                (
                    url_req,
                    What::Vod(map::ui_ref(&target.item)),
                    target.duration_secs as f64,
                    next,
                )
            }
        };
        let up_next = next.map(|(next, autoplay)| {
            let thumb = next.thumb.clone().unwrap_or_default();
            self.art.resolve(&thumb); // start the download now
            UpNext {
                next,
                thumb,
                clock: UpNextClock::new(autoplay),
            }
        });
        self.begin(load, what, state, duration, now);
        if self.session.is_some() {
            self.up_next = up_next;
        }
    }

    /// The Up-next card's Play now, its countdown at 0, or an EOF while it shows: the normal
    /// stop path (progress + Jellyfin Stopped), then the episode marked finished (the last
    /// write: `record_progress` recomputes `finished` from the position), then the next
    /// episode (resumed if the profile has a position in it). The screens below the player
    /// are not refreshed in between, unless the next episode fails to start.
    fn play_next(&mut self, now: Instant) {
        let Some(u) = self.up_next.take() else {
            return;
        };
        let Some(What::Vod(current)) = self.session.as_ref().map(|s| s.what.clone()) else {
            return;
        };
        let next = map::ui_ref(&u.next.item);
        self.advances += 1;
        eprintln!(
            "ember: up next: S{}E{} ({:?} {})",
            u.next.season, u.next.episode, next.source, next.id
        );
        self.end_session();
        if let (Some(d), Some(r)) = (self.data.as_mut(), map::data_ref(&current)) {
            if let Err(e) = d.store.mark_finished(self.active_profile, &r) {
                eprintln!("ember: history: {}", scrub(&e));
            }
        }
        self.play(
            PlayRequest {
                item: next,
                resume: None,
            },
            now,
        );
        if self.session.is_none() {
            self.back_from_player(now);
        }
    }

    /// Feed the Up-next clock the position and the time; show, count down, hide or advance.
    fn drive_up_next(&mut self, now: Instant) -> bool {
        let (Some(s), Some(u)) = (self.session.as_ref(), self.up_next.as_mut()) else {
            return false;
        };
        if !s.loaded {
            return false;
        }
        let snap = s.snapshot();
        // No position while seeking / after the end: not a reason to hide the card.
        let at = snap
            .time_pos
            .map(|pos| u.clock.on_position(pos, s.duration(), now));
        let tick = u.clock.on_tick(now, snap.paused);
        let mut dirty = false;
        for step in at.into_iter().chain([tick]) {
            dirty |= self.up_next_step(step, now);
        }
        dirty
    }

    fn up_next_step(&mut self, step: Step, now: Instant) -> bool {
        let model = match step {
            Step::Nothing => return false,
            Step::Advance => {
                self.play_next(now);
                return true;
            }
            Step::Hide => None,
            Step::Show(n) | Step::Countdown(n) => {
                let Some(u) = &self.up_next else {
                    return false;
                };
                // Resolved again each second: a thumb still downloading at Show lands later.
                let url = u.thumb.clone();
                let thumb = self.art.resolve(&url);
                self.up_next.as_ref().map(|u| u.model(thumb, n))
            }
        };
        self.osd_mut()
            .is_some_and(|o| o.update(|st| st.up_next = model))
    }

    fn play_file(&mut self, path: &str, now: Instant) {
        let state = PlaybackState {
            title: std::path::Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            ..Default::default()
        };
        self.play_fileinfo.clear();
        self.begin(LoadRequest::new(path), What::File, state, 0.0, now);
    }

    fn begin(
        &mut self,
        load: LoadRequest,
        what: What,
        state: PlaybackState,
        duration: f64,
        now: Instant,
    ) {
        if self.opts.shot {
            return;
        }
        self.subtitle_notice_until = None;
        self.user_chose_subtitle = false;
        let (Some(gl), Some(waker)) = (self.gl.clone(), self.inbox.as_ref().map(|i| i.waker()))
        else {
            eprintln!("ember: no GL context for video");
            return;
        };
        if self.session.is_some() {
            self.stop_playback(now);
        }
        // The Pi's HDMI PCM is exclusive: release it before mpv opens it.
        if let Some(s) = &self.sfx {
            if !s.set_muted(true) {
                eprintln!("ember: sound device not released in time; mpv may find it busy");
            }
        }
        let start = Start {
            what,
            load,
            profile: self.profile(),
            audio: playback::ui_audio(self.audio),
            known_duration: duration,
            secrets: self.secrets(),
            drm: self.drm_display,
        };
        match Session::start(start, &gl, waker) {
            Ok(s) => {
                eprintln!("ember: playing ({})", what_label(&s.what));
                self.session = Some(s);
                let mut osd = Osd::new(state, now);
                osd.update(|st| st.clock = playback::clock_secs());
                osd.show(now);
                self.stack.push(Layer::Osd(Box::new(osd)));
            }
            Err(e) => {
                eprintln!("ember: player: {}", self.scrub(&e));
                if let Some(s) = &self.sfx {
                    s.set_muted(false);
                }
            }
        }
    }

    /// Change channel: the old stream is torn down completely (mpv destroyed, connection
    /// closed) before the new one is opened. Many Xtream accounts allow one connection.
    fn zap(&mut self, item: ItemRef, now: Instant) {
        let Some(xt) = self.data.as_ref().and_then(|d| d.xt.as_ref()) else {
            return;
        };
        let url = xt.stream_url(StreamKind::Live, &item.id, "");
        let list = self.zap_list.clone();
        self.stop_playback(now);
        let mut state = PlaybackState::default();
        let on_now = self
            .data
            .as_ref()
            .zip(item.id.parse().ok())
            .and_then(|(d, sid)| map::on_now(&d.store, sid));
        live_state(&mut state, &list, &item.id, on_now);
        self.zap_list = list;
        self.begin(
            LoadRequest::new(url).live(),
            What::Live(item),
            state,
            0.0,
            now,
        );
    }

    fn osd_mut(&mut self) -> Option<&mut Osd> {
        self.stack.iter_mut().rev().find_map(|l| match l {
            Layer::Osd(o) => Some(o.as_mut()),
            _ => None,
        })
    }

    fn group_channels(&self, id: &str, name: &str) -> Vec<LiveChannel> {
        match &self.data {
            Some(d) => map::live_group(&d.store, id, name, &mut Art::offline())
                .map(|m| m.channels)
                .unwrap_or_default(),
            None => Vec::new(),
        }
    }

    fn live_favourites(&self) -> Vec<LiveChannel> {
        match &self.data {
            Some(d) => {
                let mut art = Art::offline();
                map::live(&d.store, &mut art)
                    .map(|m| m.favourites)
                    .unwrap_or_default()
            }
            None => Vec::new(),
        }
    }

    /// Stop: write Trex history, report to Jellyfin (unless `--no-report`), refresh Continue
    /// Watching, release the audio device and drop back to the screen playback started from.
    fn stop_playback(&mut self, now: Instant) {
        if self.end_session() {
            self.back_from_player(now);
        }
    }

    /// The player half of a stop: history for the active profile, the Jellyfin Stopped
    /// report, mpv torn down, the OSD gone. UI sounds stay muted. False when nothing played.
    fn end_session(&mut self) -> bool {
        self.subtitle_notice_until = None;
        self.up_next = None;
        let Some(s) = self.session.as_ref() else {
            self.stack.retain(|l| !matches!(l, Layer::Osd(_)));
            return false;
        };
        let (pos, dur) = (s.position(), s.duration());
        let what = s.what.clone();
        let sid = s.play_session_id.clone();
        self.home_stale = true;
        // Position first (local history, both sources), then tear the player down.
        if let (Some(d), What::Vod(item)) = (self.data.as_mut(), &what) {
            if let Some(r) = map::data_ref(item) {
                if let Err(e) =
                    d.store
                        .record_progress(self.active_profile, &r, pos as i64, dur as i64)
                {
                    eprintln!("ember: history: {}", scrub(&e));
                }
            }
        }
        let t = Instant::now();
        // Synchronous: returns once mpv has quit (streams closed, audio device released).
        self.session = None;
        // mpv's demuxer cache and decoder buffers (100+ MB after a minute of a movie) are freed
        // now but glibc keeps them in its arenas; hand them back instead of waiting for the next
        // image batch (soak: 105 MB stayed resident through idle standby after a Live stop).
        release_heap();
        self.stack.retain(|l| !matches!(l, Layer::Osd(_)));
        eprintln!(
            "ember: stopped at {pos:.0}/{dur:.0} s (mpv destroyed in {} ms)",
            t.elapsed().as_millis()
        );
        if let (Some(d), What::Vod(item)) = (self.data.as_mut(), &what) {
            if let Some(sync) = &d.sync {
                match item.source {
                    Source::Jellyfin if !self.opts.no_report => sync.playback(
                        PlaybackEvent::Stopped,
                        PlaybackReport {
                            item_id: item.id.clone(),
                            position_secs: pos,
                            paused: false,
                            play_session_id: sid,
                        },
                    ),
                    // Continue Watching refresh without any report.
                    _ => sync.refresh_continue(),
                }
            }
        }
        true
    }

    /// The UI half of a stop: sounds back, the screen playback started from refreshed.
    fn back_from_player(&mut self, now: Instant) {
        if let Some(sfx) = &self.sfx {
            sfx.set_muted(false);
        }
        match self.stack.last() {
            Some(Layer::Info(_)) => self.refresh_info(now, true),
            None => self.remap_page(now),
            _ => {}
        }
    }

    /// Every `REPORT_EVERY` while playing: Jellyfin progress (unless `--no-report`) and Trex local
    /// history. The timer advances even while paused (nothing is sent then), so its deadline
    /// never sits in the past and spins the loop.
    fn periodic(&mut self, now: Instant) {
        let Some(s) = self.session.as_mut() else {
            return;
        };
        if now.duration_since(s.last_report) < REPORT_EVERY {
            return;
        }
        s.last_report = now;
        if !s.loaded || s.snapshot().paused {
            return;
        }
        if let (What::Vod(item), Some(d)) = (&s.what, self.data.as_mut()) {
            if item.source == Source::Jellyfin && !self.opts.no_report {
                if let Some(sync) = &d.sync {
                    sync.playback(PlaybackEvent::Progress, report(item, s, false));
                }
            }
            // Local history for both sources (Jellyfin's own resume state is not read).
            if let Some(r) = map::data_ref(item) {
                let _ = d.store.record_progress(
                    self.active_profile,
                    &r,
                    s.position() as i64,
                    s.duration() as i64,
                );
            }
        }
    }

    /// Re-map once downloads have settled (also from `tick`, so a deadline is never stale).
    fn settle_art(&mut self, now: Instant) -> bool {
        if let Some(t) = self.art_dirty {
            if self.art.pending() == 0 || now.duration_since(t) >= ART_SETTLE {
                self.art_dirty = None;
                self.remap_visible(now);
                return true;
            }
        }
        false
    }

    /// The config's secrets (provider host, users, passwords, tokens), for log scrubbing.
    fn secrets(&self) -> Vec<String> {
        SECRETS.get().cloned().unwrap_or_default()
    }

    /// `text` with the secrets and URL credentials masked, for the journal (review F2).
    fn scrub(&self, text: &str) -> String {
        scrub(text)
    }

    /// Player events -> OSD, reports, end of playback. True when a redraw is needed.
    /// (The player scrubs its own log and error text with the same secrets.)
    fn pump_player(&mut self, now: Instant) -> bool {
        let Some(s) = self.session.as_mut() else {
            return false;
        };
        let mut dirty = s.frame_due();
        let mut ended = false;
        // The end was a real EOF (not an error, not a live stream giving up).
        let mut eof = false;
        let mut props = false;
        let mut auto_find_subs = false;
        for e in s.drain() {
            match e {
                Event::FileLoaded => {
                    s.loaded = true;
                    if let What::Vod(item) = &s.what {
                        if item.source == Source::Jellyfin && !self.opts.no_report {
                            if let Some(sync) = self.data.as_ref().and_then(|d| d.sync.as_ref()) {
                                sync.playback(PlaybackEvent::Start, report(item, s, false));
                            }
                        }
                        let preferred = self
                            .data
                            .as_ref()
                            .and_then(|d| d.store.profile(self.active_profile).ok().flatten())
                            .map(|p| p.subtitle_lang)
                            .unwrap_or_default();
                        let matched_id = s.snapshot().sub_tracks().find_map(|t| {
                            preferred
                                .matches_track(
                                    t.lang.as_deref().unwrap_or(""),
                                    t.title.as_deref().unwrap_or(""),
                                )
                                .then_some(t.id)
                        });
                        if let Some(id) = matched_id {
                            if s.snapshot().sid != Some(id) {
                                let _ = s.player().set_sid(Some(id));
                            }
                        } else {
                            if s.snapshot().sid.is_some() {
                                let _ = s.player().set_sid(None);
                            }
                            auto_find_subs = true;
                        }
                    }
                    props = true;
                }
                Event::EndFile { reason, error } => {
                    if let Some(e) = error {
                        eprintln!("ember: playback ended: {}", ember_player::mask_secrets(&e));
                    }
                    // Live streams restart themselves (LiveRestart / LiveGaveUp).
                    if !s.is_live() && matches!(reason, EndReason::Eof | EndReason::Error) {
                        eof = !ended && reason == EndReason::Eof;
                        ended = true;
                    }
                }
                Event::LiveGaveUp => {
                    ended = true;
                    eof = false;
                }
                Event::LiveRestart { attempt, delay } => {
                    eprintln!("ember: live stream dropped, retry {attempt} in {delay:?}");
                }
                Event::Log {
                    level,
                    prefix,
                    text,
                } => {
                    eprintln!("mpv[{prefix}] {level}: {}", text.trim_end());
                }
                Event::CommandFailed { what, error } => {
                    eprintln!("ember: mpv {what}: {}", ember_player::mask_secrets(&error));
                }
                Event::PropertyChange(_) | Event::PlaybackRestart | Event::Seek => props = true,
                _ => {}
            }
        }
        if props {
            let snap = s.snapshot().clone();
            let dur = s.duration();
            let fallback = self.play_fileinfo.clone();
            if let Some(osd) = self.osd_mut() {
                dirty |= osd.update(|st| playback::apply(st, &snap, dur, &fallback));
            }
        }
        if auto_find_subs {
            self.find_subtitles_inner(now, true);
        }
        self.periodic(now);
        if ended {
            if advances_at_end(eof, self.up_next.as_ref()) {
                self.play_next(now);
            } else {
                self.stop_playback(now);
            }
            dirty = true;
        } else {
            dirty |= self.drive_up_next(now);
        }
        dirty
    }

    // ---- data -------------------------------------------------------------------------

    fn on_change(&mut self, c: Change, now: Instant) -> bool {
        match c {
            Change::Home => self.remap_home(now),
            Change::Jellyfin => {
                self.remap_jellyfin(now);
                self.remap_home(now);
            }
            Change::Trex => {
                self.search_stale = true;
                self.remap_trex(now);
            }
            Change::Live => self.remap_live(now),
            Change::Details(item) => {
                let ui = map::ui_ref(&item);
                let matches =
                    matches!(self.stack.last(), Some(Layer::Info(s)) if s.view().item == ui);
                if matches {
                    self.refresh_info(now, false);
                }
            }
            Change::Status => {
                let info = self.system_info();
                for l in &mut self.stack {
                    if let Layer::Settings(s) = l {
                        s.set_info(info.clone());
                    }
                }
            }
        }
        true
    }

    fn remap_all(&mut self, now: Instant) {
        self.remap_home(now);
        self.remap_jellyfin(now);
        self.remap_trex(now);
        self.remap_live(now);
    }

    /// After images landed: only what is on screen.
    fn remap_visible(&mut self, now: Instant) {
        self.remap_page(now);
        match self.stack.last() {
            Some(Layer::Info(_)) => self.refresh_info(now, false),
            Some(Layer::LiveGroup { .. }) => self.remap_live_group(now),
            _ => {}
        }
    }

    fn remap_page(&mut self, now: Instant) {
        match self.page {
            Page::Home => self.remap_home(now),
            Page::Jellyfin => self.remap_jellyfin(now),
            Page::Trex => self.remap_trex(now),
            Page::Live => self.remap_live(now),
        }
    }

    fn remap_home(&mut self, now: Instant) {
        let Some(d) = &self.data else { return };
        self.home_stale = false;
        match d.store.home(self.active_profile) {
            Ok(h) => {
                let data = map::home(&h, &mut self.art);
                self.home.set_data(data, now);
            }
            Err(e) => eprintln!("ember: home: {}", scrub(&e)),
        }
    }

    fn remap_jellyfin(&mut self, now: Instant) {
        let Some(d) = &self.data else { return };
        match map::jellyfin(&d.store, self.active_profile, &mut self.art) {
            Ok(v) if !self.touched[Page::Jellyfin as usize] => {
                self.jellyfin = JellyfinScreen::new(v, now)
            }
            Ok(v) => self.jellyfin.set_data(v, now),
            Err(e) => eprintln!("ember: jellyfin wall: {}", scrub(&e)),
        }
    }

    fn remap_trex(&mut self, now: Instant) {
        let Some(d) = &self.data else { return };
        match map::trex(&d.store, self.active_profile, &mut self.art) {
            Ok(v) if !self.touched[Page::Trex as usize] => {
                self.trex = TrexScreen::new(v, now);
                self.trex_answered.clear();
            }
            Ok(v) => self.trex.set_data(v, now),
            Err(e) => eprintln!("ember: trex: {}", scrub(&e)),
        }
        // Re-answer the pages already shown (new art, or a re-synced catalogue).
        for req in self.trex_answered.clone() {
            if let Ok((total, items)) =
                map::trex_page(&d.store, self.active_profile, &req.query, &mut self.art)
            {
                self.trex
                    .set_page(req.generation, total, req.query.offset as usize, items, now);
            }
        }
        self.answer_trex(now);
    }

    fn remap_live(&mut self, now: Instant) {
        if let Some(d) = &self.data {
            let mut ids: Vec<i64> = d
                .store
                .live_favourites()
                .map(|f| f.iter().map(|c| c.stream_id).collect())
                .unwrap_or_default();
            for l in &self.stack {
                if let Layer::LiveGroup { id, .. } = l {
                    if let Ok(chs) = d.store.live_channels(id) {
                        ids.extend(chs.iter().map(|c| c.stream_id));
                    }
                }
            }
            if let Some(Session {
                what: What::Live(item),
                ..
            }) = &self.session
            {
                ids.extend(item.id.parse::<i64>().ok());
            }
            self.epg_until = map::guide_until(&d.store, &ids);
            match map::live(&d.store, &mut self.art) {
                Ok(v) if !self.touched[Page::Live as usize] => self.live = LiveTv::new(v, now),
                Ok(v) => self.live.set_model(v, now),
                Err(e) => eprintln!("ember: live: {}", scrub(&e)),
            }
        }
        self.remap_live_group(now);
    }

    fn remap_live_group(&mut self, now: Instant) {
        let Some(d) = &self.data else { return };
        for l in &mut self.stack {
            if let Layer::LiveGroup { screen, id, name } = l {
                if let Ok(m) = map::live_group(&d.store, id, name, &mut self.art) {
                    screen.set_model(m, now);
                }
            }
        }
    }

    /// Serve the Trex wall's page requests from SQLite (or the sample set).
    fn answer_trex(&mut self, now: Instant) {
        while let Some(req) = self.trex.take_request() {
            let (total, items) = match &self.data {
                Some(d) => {
                    match map::trex_page(&d.store, self.active_profile, &req.query, &mut self.art) {
                        Ok(p) => p,
                        Err(e) => {
                            eprintln!("ember: trex search: {}", scrub(&e));
                            (0, Vec::new())
                        }
                    }
                }
                None => sample_search(&self.opts.sample_dir, &req.query),
            };
            self.trex
                .set_page(req.generation, total, req.query.offset as usize, items, now);
            self.trex_answered
                .retain(|r| r.generation == req.generation);
            self.trex_answered.push(req);
        }
    }

    // ---- time -------------------------------------------------------------------------

    fn home_visible(&self) -> bool {
        self.page == Page::Home && self.stack.is_empty()
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        self.idle.set_blocked(self.idle_blocked(), now);
        if self.idle.asleep() {
            // Nobody is watching: no spotlight, clock or art timers until a key wakes it.
            if self.power_check.is_some_and(|t| now >= t) {
                self.power_check = Some(now + POWER_CHECK);
                let on = self.display().power();
                if self.idle.power_report(on, now) {
                    self.woke(now, "the projector reports it is on");
                    return true;
                }
                // A fresh answer for the next look (the state only changes on CEC traffic,
                // and a projector turned on with its own remote may not announce itself).
                self.display().refresh_power();
            }
            return false;
        }
        if let Some((_, tries)) = self.start_check.filter(|(t, _)| now >= *t) {
            self.start_check = None;
            match self.display().power() {
                Some(false) if self.idle.already_off() => {
                    // Off already (e.g. booted at night): no standby to send, just stop drawing.
                    eprintln!("ember: display: the projector is off at start → asleep");
                    self.asleep_effects(false);
                    return false;
                }
                None if tries > 1 => self.start_check = Some((now + START_CHECK, tries - 1)),
                _ => {}
            }
        }
        if self.idle.expire(now) {
            let secs = self.idle.timeout().unwrap_or_default().as_secs();
            self.asleep_now(&format!("{secs} s idle on the menus"));
            return false;
        }
        let mut changed = false;
        if self.subtitle_notice_until.is_some_and(|t| now >= t) {
            self.subtitle_notice_until = None;
            if let Some(o) = self.osd_mut() {
                o.update(|st| st.subtitle_notice.clear());
            }
            changed = true;
        }
        if self.home_visible() {
            changed |= self.home.tick(now);
        } else {
            changed |= self.home.tick_clock();
        }
        let minute = minute_now();
        if minute != self.last_minute {
            self.last_minute = minute;
            let (h, m) = local_hm();
            for l in &mut self.stack {
                match l {
                    Layer::Info(s) => changed |= s.set_clock(h, m),
                    Layer::Osd(o) => changed |= o.update(|st| st.clock = playback::clock_secs()),
                    _ => {}
                }
            }
            if self.page != Page::Home {
                changed = true; // the top menu clock
            }
        }
        changed |= self.settle_art(now);
        // A failed download's retry came due: re-map what is on screen, which resolves (and
        // so retries) it, even when nothing else would re-map (an idle Home after a boot
        // whose network came up late).
        if self.art.take_due(now) {
            self.remap_visible(now);
            changed = true;
        }
        // A live restart after a stream error is scheduled inside the player, with no
        // wakeup of its own: run it on time (review F12).
        if self
            .session
            .as_ref()
            .and_then(|s| s.restart_deadline())
            .is_some_and(|t| now >= t)
        {
            changed |= self.pump_player(now);
        }
        self.periodic(now);
        changed |= self.drive_up_next(now);
        if self.epg_until.is_some_and(|t| map::unix_now() >= t) {
            self.remap_live(now);
            self.refresh_live_osd();
            changed = true;
        }
        for l in &mut self.stack {
            changed |= l.screen_mut().tick(now);
        }
        changed
    }

    /// A programme changed on the playing channel: new title / times in the OSD.
    fn refresh_live_osd(&mut self) {
        let Some(What::Live(item)) = self.session.as_ref().map(|s| s.what.clone()) else {
            return;
        };
        let on_now = self
            .data
            .as_ref()
            .zip(item.id.parse().ok())
            .and_then(|(d, sid)| map::on_now(&d.store, sid));
        let list = self.zap_list.clone();
        if let Some(osd) = self.osd_mut() {
            osd.update(|st| live_state(st, &list, &item.id, on_now));
        }
    }

    pub fn animating(&self, now: Instant) -> bool {
        if self.idle.asleep() {
            return false;
        }
        if self.loading.as_ref().is_some_and(|l| !l.done()) {
            return true;
        }
        let page = match self.page {
            Page::Home => self.home_visible() && self.home.animating(now),
            Page::Jellyfin => self.jellyfin.animating(now),
            Page::Trex => self.trex.animating(now),
            Page::Live => self.live.animating(now),
        };
        page || self.stack.iter().any(|l| l.screen().animating(now))
    }

    /// The only animation is one that may run at half the display rate (the Home
    /// spotlight's idle crossfade); see `App::only_crossfading`.
    pub fn half_rate(&self, now: Instant) -> bool {
        self.home_visible() && self.session.is_none() && self.home.only_crossfading(now)
    }

    pub fn next_deadline(&self, now: Instant) -> Instant {
        if self.idle.asleep() {
            return self.power_check.unwrap_or(now + FAR).max(now);
        }
        let mut d = self.home.next_deadline(now); // the clock minute (and spotlight steps)
        if !self.home_visible() {
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            d = now + Duration::from_secs(60 - secs % 60) + Duration::from_millis(50);
        }
        for l in &self.stack {
            if let Some(t) = l.screen().next_deadline(now) {
                d = d.min(t);
            }
        }
        if let Some(t) = self.art_dirty {
            d = d.min(t + ART_SETTLE);
        }
        if let Some(t) = self.art.retry_due() {
            d = d.min(t);
        }
        if let Some(s) = &self.session {
            d = d.min(s.last_report + REPORT_EVERY);
            if let Some(t) = s.restart_deadline() {
                d = d.min(t);
            }
        }
        if let Some(t) = self.epg_until {
            let secs = (t - map::unix_now()).max(0) as u64;
            d = d.min(now + Duration::from_secs(secs) + Duration::from_millis(500));
        }
        if let Some(t) = self.idle.deadline() {
            d = d.min(t);
        }
        if let Some((t, _)) = self.start_check {
            d = d.min(t);
        }
        if let Some(t) = self.subtitle_notice_until {
            d = d.min(t);
        }
        if let Some(t) = self.up_next.as_ref().and_then(|u| u.clock.deadline()) {
            d = d.min(t);
        }
        d.max(now)
    }

    // ---- drawing ----------------------------------------------------------------------

    pub fn draw(&self, r: &mut Renderer, now: Instant) {
        // While loading: ask for the spotlight's art before Home's draw queues the posters
        // and the neighbouring spots, so the decode the overlay waits for runs first.
        let loading = self.loading.as_ref().filter(|l| !l.done());
        let ready = loading.is_some() && draw::home_ready(&self.home, r);
        self.draw_screens(r, now);
        if let Some(l) = loading {
            // Home is drawn under the overlay all along, so its art is requested (and
            // decoded) while the logo shows; ready = data plus the spotlight's art.
            let d = &self.home.data;
            let pending = r.images_pending();
            let why = || {
                let spot = d.spots.get(self.home.spot);
                format!(
                    "{} spots, {} rows, {pending} images decoding; spot {} bg {:?} logo {:?}",
                    d.spots.len(),
                    d.rows.len(),
                    self.home.spot,
                    spot.map(|s| std::path::Path::new(&s.bg).file_name().map(|n| n.to_string_lossy().into_owned())),
                    spot.map(|s| std::path::Path::new(&s.logo).file_name().map(|n| n.to_string_lossy().into_owned())),
                )
            };
            l.draw(r, now, ready, why);
        }
    }

    fn draw_screens(&self, r: &mut Renderer, now: Instant) {
        // While playing, video is under the OSD: nothing below it is drawn.
        if let Some(i) = self.stack.iter().rposition(|l| matches!(l, Layer::Osd(_))) {
            if self.session.is_some() {
                let n = self.stack.len();
                for (k, l) in self.stack[i..].iter().enumerate() {
                    let top = i + k + 1 == n;
                    draw_screen(l.screen(), r, now, !top);
                }
                return;
            }
        }
        let n = self.stack.len();
        // Lowest layer still showing: walk down over transparent (modal) layers.
        let mut first = n;
        while first > 0 && self.stack[first - 1].screen().transparent() {
            first -= 1;
        }
        let page_has_focus = n == 0 && self.menu.is_none();
        if first == 0 {
            if self.page == Page::Home {
                if n == 0 {
                    draw::draw(&self.home, r, now);
                } else {
                    widgets::with_focus_hidden(|| draw::draw(&self.home, r, now));
                }
            } else {
                let s: &dyn Screen = match self.page {
                    Page::Jellyfin => &self.jellyfin,
                    Page::Trex => &self.trex,
                    _ => &self.live,
                };
                draw_screen(s, r, now, !page_has_focus);
                let menu = if n == 0 { self.menu } else { None };
                widgets::top_menu(r, self.page, menu, self.home.clock());
            }
        } else {
            let l = &self.stack[first - 1];
            let top = first == n;
            draw_screen(l.screen(), r, now, !top || self.menu.is_some());
            if l.is_page() {
                let menu = if top { self.menu } else { None };
                widgets::top_menu(r, self.page, menu, self.home.clock());
            }
        }
        // Settings under the profile-name keyboard or the PIN pad: its card would show
        // through their dimmed backdrop, under their text.
        let covered = self.stack[first..]
            .iter()
            .rposition(|l| matches!(l, Layer::Keyboard(_) | Layer::PinPad(_)))
            .map_or(0, |i| first + i);
        for (k, l) in self.stack[first..].iter().enumerate() {
            let top = first + k + 1 == n;
            if first + k < covered && matches!(l, Layer::Settings(_)) {
                continue;
            }
            draw_screen(l.screen(), r, now, !top);
        }
    }
}

fn draw_screen(s: &dyn Screen, r: &mut Renderer, now: Instant, hide_focus: bool) {
    if !s.transparent() {
        // Every opaque Ember page sits on e_base (skin `EmberBase`); the renderer clears to
        // black, and the page screens draw only their content.
        r.fill(
            ember_core::Rect::new(0.0, 0.0, ember_render::CANVAS_W, ember_render::CANVAS_H),
            0.0,
            ember_core::color::tokens::BASE,
        );
    }
    if hide_focus {
        widgets::with_focus_hidden(|| s.draw(r, now));
    } else {
        s.draw(r, now);
    }
}

fn cur_view(l: Option<&Layer>) -> &ember_ui::info::InfoView {
    match l {
        Some(Layer::Info(s)) => s.view(),
        _ => unreachable!("refresh_info checked the top layer"),
    }
}

fn report(item: &ItemRef, s: &Session, paused: bool) -> PlaybackReport {
    PlaybackReport {
        item_id: item.id.clone(),
        position_secs: s.position(),
        paused,
        play_session_id: s.play_session_id.clone(),
    }
}

/// `malloc_trim`: return freed heap to the kernel (glibc only).
fn release_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only walks glibc's own arenas; any thread may call it.
    unsafe {
        libc::malloc_trim(0);
    }
}

fn what_label(w: &What) -> String {
    match w {
        What::Vod(i) => format!("{:?} {:?} {}", i.source, i.kind, i.id),
        What::Live(i) => format!("live {}", i.id),
        What::File => "file".into(),
    }
}

/// The OSD for a live channel: title = the programme on now (else the channel), sub line
/// `101 · TRT 1 · 21:00 – 22:00`, and the programme end for `Ends`.
fn live_state(
    st: &mut PlaybackState,
    list: &[LiveChannel],
    id: &str,
    on_now: Option<(String, String, i64)>,
) {
    st.live = true;
    st.channels = map::osd_channels(list);
    let i = list.iter().position(|c| c.id == id);
    st.current_channel = i.unwrap_or(0);
    let ch = i.map(|i| &list[i]);
    let name = ch
        .map(|c| c.name.clone())
        .unwrap_or_else(|| "Live TV".into());
    let mut sub: Vec<String> = Vec::new();
    if let Some(c) = ch.filter(|c| c.num > 0) {
        sub.push(c.num.to_string());
    }
    match on_now {
        Some((title, span, stop)) => {
            st.title = title;
            sub.push(name);
            sub.push(span);
            let off = ember_data::sync::utc_offset(stop);
            st.live_end = Some(((stop + off).rem_euclid(86400)) as u32);
        }
        None => {
            st.title = name;
            st.live_end = None;
        }
    }
    st.subtitle = sub.join(" · ");
    st.position = 0.0;
    st.duration = 0.0;
}

fn sample_search(
    dir: &str,
    q: &ember_ui::trex::TrexQuery,
) -> (usize, Vec<ember_ui::jellyfin::wall::Poster>) {
    let d = ember_ui::trex::sample_data(dir);
    let tab = if q.kind == Kind::Show {
        d.shows
    } else {
        d.movies
    };
    let text = q.text.to_lowercase();
    let mut all: Vec<_> = tab.new.into_iter().chain(tab.trending).collect();
    all.dedup_by(|a, b| a.item == b.item);
    let hits: Vec<_> = all
        .into_iter()
        .filter(|p| text.is_empty() || p.title.to_lowercase().contains(&text))
        .map(|mut p| {
            p.tag = ember_ui::jellyfin::wall::Tag::None;
            p
        })
        .collect();
    let total = hits.len();
    let page = hits
        .into_iter()
        .skip(q.offset as usize)
        .take(q.limit as usize)
        .collect();
    (total, page)
}

fn open_data() -> Option<Data> {
    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ember: config: {e}");
            return None;
        }
    };
    for w in &cfg.warnings {
        eprintln!("ember: config: {w}");
    }
    if !cfg.jellyfin_enabled() && !cfg.xtream_enabled() {
        return None;
    }
    let db = cfg.db_path();
    if let Some(dir) = db.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let store = match Store::open(&db) {
        Ok(s) => s
            .with_art_dir(cfg.art_dir())
            .with_picon_dir(ember_data::config::expand(&cfg.live.picon_dir)),
        Err(e) => {
            eprintln!("ember: store {}: {e}", db.display());
            return None;
        }
    };
    let http = ember_data::clients::http_client();
    let jf = Jellyfin::new(http.clone(), &cfg.jellyfin);
    let bazarr = Bazarr::new(http.clone(), &cfg.bazarr);
    let mdb = Mdblist::new(http.clone(), &cfg.mdblist.api_key);
    let xt = Xtream::new(http, &cfg.xtream);
    if !cfg.trakt_enabled() {
        eprintln!("ember: Trakt not configured");
    }
    Some(Data {
        cfg,
        store,
        sync: None,
        jf,
        xt,
        bazarr,
        mdb,
    })
}

fn local_hm() -> (u32, u32) {
    let s = playback::clock_secs();
    (s / 3600, (s / 60) % 60)
}

fn audio_name(a: AudioOutput) -> &'static str {
    match a {
        AudioOutput::HdmiAuto => "hdmi_auto",
        AudioOutput::Passthrough => "passthrough",
        AudioOutput::StereoPcm => "stereo_pcm",
    }
}

fn parse_audio(s: &str) -> Option<AudioOutput> {
    Some(match s {
        "hdmi_auto" => AudioOutput::HdmiAuto,
        "passthrough" => AudioOutput::Passthrough,
        "stereo_pcm" => AudioOutput::StereoPcm,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell() -> (Shell, Instant) {
        let now = Instant::now();
        let opts = Options {
            sample: true,
            sample_dir: "unused".into(),
            no_sfx: true,
            no_sync: true,
            no_power: true,
            ..Default::default()
        };
        let mut s = Shell::new(opts, now);
        // Sample mode seeds two profiles (Han & Nur), so dismiss the startup picker to reach Home.
        if gate_up(&s) {
            s.key(Key::Ok, now);
        }
        (s, now)
    }

    fn press(s: &mut Shell, now: Instant, keys: &[Key]) {
        for k in keys {
            s.key(*k, now);
        }
    }

    /// A headless mpv session (no GL, no audio device) with the OSD on top, as `begin` makes.
    fn playing(s: &mut Shell, url: &str, now: Instant) {
        let what = What::Live(ItemRef {
            source: Source::Live,
            kind: Kind::Channel,
            id: "1".into(),
        });
        let sess = Session::headless(what, LoadRequest::new(url)).expect("headless mpv");
        s.session = Some(sess);
        let mut osd = Osd::new(PlaybackState::default(), now);
        osd.show(now);
        s.stack.push(Layer::Osd(Box::new(osd)));
    }

    const CLIP: &str = "av://lavfi:testsrc=duration=60:size=320x240:rate=25";

    fn stopped(s: &Shell) -> bool {
        s.session.is_none() && !s.stack.iter().any(|l| matches!(l, Layer::Osd(_)))
    }

    fn idle_shell(secs: u64) -> (Shell, Instant) {
        let now = Instant::now();
        let opts = Options {
            sample: true,
            sample_dir: "unused".into(),
            no_sfx: true,
            no_sync: true,
            no_power: true,
            idle_standby: Some(Duration::from_secs(secs)),
            ..Default::default()
        };
        let mut s = Shell::new(opts, now);
        if gate_up(&s) {
            s.key(Key::Ok, now);
        }
        (s, now)
    }

    #[test]
    fn idle_standby_on_the_menus_and_the_waking_key_is_swallowed() {
        let (mut s, t0) = idle_shell(10);
        let at = |n: u64| t0 + Duration::from_secs(n);
        assert!(
            s.next_deadline(t0) <= at(10),
            "the idle deadline is in the loop"
        );
        s.tick(at(5));
        s.key(Key::Down, at(5));
        s.key(Key::Up, at(5));
        s.tick(at(14));
        assert!(!s.asleep(), "the keys restarted the timer");
        s.tick(at(15));
        assert!(s.asleep());
        assert_eq!(s.standbys, 1, "standby sent once");
        assert!(!s.tick(at(16)), "asleep: no redraws");
        assert!(!s.animating(at(16)));
        assert!(
            s.next_deadline(at(16)) >= at(16) + Duration::from_secs(3600),
            "asleep: no wakeups"
        );
        // Down would move focus off the spotlight: as the waking key it does nothing.
        let before = s.home.focus;
        assert!(s.key(Key::Down, at(100)), "redraw once on wake");
        assert!(!s.asleep());
        assert_eq!(s.home.focus, before, "the waking key is swallowed");
        s.key(Key::Down, at(101));
        assert_ne!(s.home.focus, before, "the next key is a normal key");
    }

    #[test]
    fn a_fresh_start_never_goes_to_standby_early() {
        let (mut s, t0) = idle_shell(900);
        for n in [0, 1, 2, 8, 60, 899] {
            s.tick(t0 + Duration::from_secs(n));
            assert!(!s.asleep(), "{n} s after start");
        }
        assert_eq!(s.standbys, 0);
        s.tick(t0 + Duration::from_secs(900));
        assert!(s.asleep());
        assert_eq!(s.standbys, 1);
    }

    #[test]
    fn idle_timer_never_runs_while_playing() {
        let (mut s, t0) = idle_shell(10);
        let at = |n: u64| t0 + Duration::from_secs(n);
        playing(&mut s, CLIP, t0);
        s.tick(at(1));
        s.tick(at(60));
        assert!(!s.asleep(), "playing (or paused) never sleeps");
        s.key(Key::Stop, at(60));
        assert!(stopped(&s));
        s.tick(at(61)); // the first loop iteration without a session
        s.tick(at(70));
        assert!(!s.asleep(), "the timer restarts when playback ends");
        s.tick(at(71));
        assert!(s.asleep());
    }

    #[test]
    fn settings_turn_off_projector() {
        let (mut s, now) = idle_shell(0);
        assert!(s.idle.timeout().is_none(), "0 disables the timer");
        s.select_menu(NAV_GEAR, now);
        assert!(matches!(s.stack.last(), Some(Layer::Settings(_))));
        press(
            &mut s,
            now,
            &[Key::Down, Key::Down, Key::Down, Key::Ok, Key::Ok],
        );
        assert!(s.asleep(), "Power → Turn off projector");
        assert_eq!(s.standbys, 1);
        assert!(s.stack.is_empty(), "Settings closes");
        s.key(Key::Back, now);
        assert!(!s.asleep());
    }

    #[test]
    fn every_way_out_of_the_player_stops_it() {
        let (mut s, now) = shell();
        // Stop key.
        playing(&mut s, CLIP, now);
        s.key(Key::Stop, now);
        assert!(stopped(&s), "Stop");
        // Back: the first hides the OSD, the second stops (never leaves it playing).
        playing(&mut s, CLIP, now);
        s.key(Key::Back, now);
        assert!(s.session.is_some(), "first Back only hides the OSD");
        s.key(Key::Back, now);
        assert!(stopped(&s), "second Back");
        // Home from the player.
        playing(&mut s, CLIP, now);
        s.key(Key::Home, now);
        assert!(stopped(&s), "Home");
        assert_eq!(s.page, Page::Home);
        // Stop button on the OSD (Play/Pause, Stop, ...).
        playing(&mut s, CLIP, now);
        s.key(Key::Right, now);
        s.key(Key::Ok, now);
        assert!(stopped(&s), "Stop button");
        // Page switch / go home from code paths that leave the player.
        playing(&mut s, CLIP, now);
        s.select_menu(1, now);
        assert!(stopped(&s), "menu jump");
        // Shutdown (SIGTERM / quit).
        playing(&mut s, CLIP, now);
        s.shutdown();
        assert!(s.session.is_none(), "shutdown");
    }

    #[test]
    fn overdue_timers_never_leave_a_deadline_in_the_past() {
        let (mut s, now) = shell();
        playing(&mut s, CLIP, now);
        let later = now + Duration::from_secs(30);
        // As if paused for 30 s: no mpv wakeups, so only the loop's own timeout runs tick().
        s.session.as_mut().unwrap().last_report = now;
        s.art_dirty = Some(now);
        s.tick(later);
        assert!(
            s.next_deadline(later) > later,
            "the loop would spin with timeout 0"
        );
        s.shutdown();
    }

    #[test]
    fn a_failed_stream_stops_playback() {
        let (mut s, now) = shell();
        let what = What::Vod(ItemRef {
            source: Source::Trex,
            kind: Kind::Movie,
            id: "x".into(),
        });
        s.session =
            Some(Session::headless(what, LoadRequest::new("/nonexistent/ember.mkv")).unwrap());
        s.stack.push(Layer::Osd(Box::new(Osd::new(
            PlaybackState::default(),
            now,
        ))));
        let give_up = Instant::now() + Duration::from_secs(10);
        while s.session.is_some() && Instant::now() < give_up {
            s.pump(Instant::now());
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(stopped(&s), "EndFile(Error) ends the session");
    }

    #[test]
    fn menu_switches_pages_and_back_goes_home() {
        let (mut s, now) = shell();
        press(&mut s, now, &[Key::Up, Key::Right, Key::Ok]);
        assert_eq!(s.page, Page::Jellyfin);
        assert_eq!(s.menu, Some(1), "menu keeps focus after OK");
        press(&mut s, now, &[Key::Down]);
        assert_eq!(s.menu, None, "Down hands focus to the page");
        // Up at the page's top edge (tabs) returns to the menu.
        press(&mut s, now, &[Key::Up, Key::Up, Key::Up]);
        assert_eq!(s.menu, Some(1));
        press(&mut s, now, &[Key::Back]);
        assert_eq!((s.page, s.menu), (Page::Home, None));
    }

    #[test]
    fn gear_opens_settings_and_back_closes_it() {
        let (mut s, now) = shell();
        press(&mut s, now, &[Key::Up]);
        press(&mut s, now, &[Key::Right; 4]);
        press(&mut s, now, &[Key::Ok]);
        assert!(matches!(s.stack.last(), Some(Layer::Settings(_))));
        press(&mut s, now, &[Key::Back]);
        assert!(s.stack.is_empty());
    }

    #[test]
    fn power_commands_respect_no_power() {
        let (mut s, now) = shell();
        s.command(Command::RestartEmber, now);
        assert_eq!(s.exit, None);
    }

    #[test]
    fn info_from_a_page_and_back() {
        let (mut s, now) = shell();
        press(&mut s, now, &[Key::Up, Key::Right, Key::Ok, Key::Down]);
        // Jellyfin sample: focus on the first poster after Down? The wall starts focused.
        press(&mut s, now, &[Key::Ok]);
        assert!(
            matches!(s.stack.last(), Some(Layer::Info(_))),
            "OK on a poster opens Info"
        );
        press(&mut s, now, &[Key::Back]);
        assert!(s.stack.is_empty());
        assert_eq!(s.page, Page::Jellyfin);
    }

    // ---- profiles and Up-next --------------------------------------------------------

    /// A shell over a real (in-memory) store, as on the appliance but with nothing synced.
    fn store_shell(store: Store) -> (Shell, Instant) {
        let now = Instant::now();
        let opts = Options {
            sample_dir: "unused".into(),
            no_sfx: true,
            no_sync: true,
            no_power: true,
            ..Default::default()
        };
        let data = Data {
            cfg: Config::default(),
            store,
            sync: None,
            jf: None,
            xt: None,
            bazarr: None,
            mdb: None,
        };
        (Shell::with_data(opts, Some(data), now), now)
    }

    fn st(s: &Shell) -> &Store {
        s.store().unwrap()
    }

    fn gate_up(s: &Shell) -> bool {
        matches!(s.stack.last(), Some(Layer::Profiles(p)) if p.gate())
    }

    fn two_profiles() -> (Store, ProfileId) {
        // Fresh stores seed Han (id 1) and Nur (id 2).
        (Store::open_in_memory().unwrap(), ProfileId(2))
    }

    #[test]
    fn the_gate_shows_only_when_there_is_a_choice_or_a_pin() {
        let mut one_store = Store::open_in_memory().unwrap();
        one_store.delete_profile(ProfileId(2)).unwrap();
        let (s, _) = store_shell(one_store);
        assert!(
            s.stack.is_empty(),
            "one profile without a PIN: straight to Home"
        );
        assert_eq!(s.active_profile, ProfileId::DEFAULT);

        let (store, _) = two_profiles();
        let (s, _) = store_shell(store);
        assert!(gate_up(&s), "two profiles: who's watching?");
        assert_eq!(s.page, Page::Home, "over Home");

        let mut store = Store::open_in_memory().unwrap();
        store.delete_profile(ProfileId(2)).unwrap();
        store
            .set_profile_pin(ProfileId::DEFAULT, Some("1234"))
            .unwrap();
        let (s, _) = store_shell(store);
        assert!(gate_up(&s), "the only profile has a PIN");

        let now = Instant::now();
        let sample_shell = Shell::new(
            Options {
                sample: true,
                sample_dir: "unused".into(),
                no_sfx: true,
                no_sync: true,
                no_power: true,
                ..Default::default()
            },
            now,
        );
        assert!(
            gate_up(&sample_shell),
            "sample library seeds Han and Nur so the picker opens at startup"
        );
    }

    #[test]
    fn the_gate_keeps_the_remote_until_a_profile_is_chosen() {
        let (store, kids) = two_profiles();
        let (mut s, now) = store_shell(store);
        press(&mut s, now, &[Key::Back, Key::Home, Key::Menu]);
        assert!(gate_up(&s));
        press(&mut s, now, &[Key::Right, Key::Ok]);
        assert!(s.stack.is_empty(), "picked: Home");
        assert_eq!(s.active_profile, kids);
    }

    #[test]
    fn selecting_a_profile_is_remembered_and_keeps_its_own_list() {
        let (store, kids) = two_profiles();
        let (mut s, now) = store_shell(store);
        let movie = ItemRef {
            source: Source::Trex,
            kind: Kind::Movie,
            id: "42".into(),
        };
        let r = map::data_ref(&movie).unwrap();
        s.command(Command::SelectProfile(kids.0), now);
        assert_eq!(s.active_profile, kids);
        assert_eq!(
            st(&s).meta("active_profile").unwrap().as_deref(),
            Some(kids.0.to_string().as_str())
        );
        assert!(s.stack.is_empty(), "the picker closed");
        s.command(
            Command::SetMyList {
                item: movie.clone(),
                on: true,
            },
            now,
        );
        assert!(st(&s).in_my_list(kids, &r).unwrap());
        assert!(!st(&s).in_my_list(ProfileId::DEFAULT, &r).unwrap());

        // A restart comes back as Kids (the gate still asks, focused on Kids).
        let Data { store, .. } = s.data.take().unwrap();
        let (s, _) = store_shell(store);
        assert_eq!(s.active_profile, kids);
        assert!(matches!(s.stack.last(), Some(Layer::Profiles(p)) if p.focus() == 1));
    }

    #[test]
    fn a_remembered_profile_that_is_gone_falls_back_to_profile_one() {
        let store = Store::open_in_memory().unwrap();
        store.set_meta("active_profile", "9").unwrap();
        let (s, _) = store_shell(store);
        assert_eq!(s.active_profile, ProfileId::DEFAULT);
    }

    #[test]
    fn a_pin_profile_unlocks_only_with_its_pin() {
        let (mut store, kids) = two_profiles();
        store.set_profile_pin(kids, Some("2580")).unwrap();
        let (mut s, now) = store_shell(store);
        press(&mut s, now, &[Key::Right, Key::Ok]);
        assert!(matches!(s.stack.last(), Some(Layer::PinPad(_))));
        let submit = |pin: &str| Command::SubmitPin {
            purpose: PinPurpose::Unlock { profile: kids.0 },
            current: Some(pin.into()),
            new: None,
        };
        s.command(submit("1111"), now);
        match s.stack.last() {
            Some(Layer::PinPad(p)) => assert_eq!(p.message(), "Wrong PIN"),
            _ => panic!("the pad stays after a wrong PIN"),
        }
        assert_eq!(s.active_profile, ProfileId::DEFAULT);
        s.command(submit("2580"), now);
        assert!(s.stack.is_empty(), "pad and picker closed");
        assert_eq!(s.active_profile, kids);
        // A stale picker's SelectProfile on a PIN profile asks for the PIN.
        s.command(Command::SelectProfile(kids.0), now);
        assert!(matches!(s.stack.last(), Some(Layer::PinPad(_))));
    }

    #[test]
    fn set_change_and_remove_a_pin_from_settings() {
        let (mut s, now) = store_shell(Store::open_in_memory().unwrap());
        let one = ProfileId::DEFAULT;
        s.open(Route::Settings, now);
        let pin = |s: &mut Shell, purpose, current: Option<&str>, new: Option<&str>| {
            s.open(
                Route::PinPad {
                    purpose,
                    name: "Home".into(),
                },
                now,
            );
            s.command(
                Command::SubmitPin {
                    purpose,
                    current: current.map(String::from),
                    new: new.map(String::from),
                },
                now,
            );
        };
        pin(&mut s, PinPurpose::Set { profile: 1 }, None, Some("1234"));
        assert!(
            matches!(s.stack.last(), Some(Layer::Settings(_))),
            "pad closed"
        );
        assert!(st(&s).check_profile_pin(one, "1234").unwrap());
        let Some(Layer::Settings(set)) = s.stack.last() else {
            unreachable!()
        };
        assert!(set.model().profile.has_pin, "Settings refreshed");

        pin(
            &mut s,
            PinPurpose::Change { profile: 1 },
            Some("0000"),
            Some("4321"),
        );
        assert!(
            matches!(s.stack.last(), Some(Layer::PinPad(_))),
            "wrong current"
        );
        s.stack.pop();
        pin(
            &mut s,
            PinPurpose::Change { profile: 1 },
            Some("1234"),
            Some("4321"),
        );
        assert!(st(&s).check_profile_pin(one, "4321").unwrap());
        assert!(!st(&s).check_profile_pin(one, "1234").unwrap());

        pin(
            &mut s,
            PinPurpose::Remove { profile: 1 },
            Some("4321"),
            None,
        );
        assert!(!st(&s).profile(one).unwrap().unwrap().has_pin);
        assert!(matches!(s.stack.last(), Some(Layer::Settings(_))));
    }

    #[test]
    fn add_rename_and_delete_profiles_through_settings() {
        let (mut s, now) = store_shell(Store::open_in_memory().unwrap());
        s.open(Route::Settings, now);
        // Root: Refresh, Audio, Info, Power, Profile → Profile: Switch, Rename, Colour,
        // Autoplay, Default subtitles, Set PIN, Add profile.
        press(&mut s, now, &[Key::Down; 4]);
        press(&mut s, now, &[Key::Ok]);
        press(&mut s, now, &[Key::Down; 6]);
        press(&mut s, now, &[Key::Ok]);
        assert!(matches!(s.stack.last(), Some(Layer::Keyboard(_))));
        s.command(
            Command::CreateProfile {
                name: "kids".into(),
            },
            now,
        );
        assert!(
            matches!(s.stack.last(), Some(Layer::Settings(_))),
            "keyboard closed"
        );
        let kids = st(&s).profiles().unwrap()[2].clone();
        assert_eq!(kids.name, "Kids", "first letter capitalised");
        assert_eq!(kids.color, 2, "the next free palette colour");
        let Some(Layer::Settings(set)) = s.stack.last() else {
            unreachable!()
        };
        assert_eq!(set.model().profiles.len(), 3, "Settings refreshed");

        // A name the store refuses keeps the keyboard open.
        s.open(
            Route::ProfileName {
                profile: Some(kids.id.0),
                text: String::new(),
            },
            now,
        );
        s.command(
            Command::RenameProfile {
                id: kids.id.0,
                name: "x".repeat(30),
            },
            now,
        );
        assert!(matches!(s.stack.last(), Some(Layer::Keyboard(_))));
        s.command(
            Command::RenameProfile {
                id: kids.id.0,
                name: "  ünal ".into(),
            },
            now,
        );
        assert!(matches!(s.stack.last(), Some(Layer::Settings(_))));
        assert_eq!(st(&s).profile(kids.id).unwrap().unwrap().name, "Ünal");

        s.command(
            Command::SetAutoplay {
                id: kids.id.0,
                on: false,
            },
            now,
        );
        s.command(
            Command::SetProfileColor {
                id: kids.id.0,
                color: 5,
            },
            now,
        );
        s.command(
            Command::SetSubtitleLang {
                id: kids.id.0,
                lang: "tr".into(),
            },
            now,
        );
        let p = st(&s).profile(kids.id).unwrap().unwrap();
        assert_eq!(
            (p.autoplay, p.color, p.subtitle_lang),
            (false, 5, SubtitleLang::Tr)
        );
        assert!(
            matches!(s.stack.last(), Some(Layer::Settings(_))),
            "stays open"
        );

        // Delete the active profile: back to profile 1, everything closed.
        s.command(Command::SelectProfile(kids.id.0), now);
        assert_eq!(s.active_profile, kids.id);
        s.open(Route::Settings, now);
        press(&mut s, now, &[Key::Down; 4]);
        press(&mut s, now, &[Key::Ok]);
        // Switch, Rename, Colour, Autoplay, Default subtitles, Set PIN, Add, Delete.
        press(&mut s, now, &[Key::Down; 7]);
        press(&mut s, now, &[Key::Ok, Key::Up, Key::Ok]);
        assert_eq!(st(&s).profiles().unwrap().len(), 2);
        assert_eq!(s.active_profile, ProfileId::DEFAULT);
        assert_eq!(st(&s).meta("active_profile").unwrap().as_deref(), Some("1"));
        assert!(s.stack.is_empty());
        assert_eq!(s.page, Page::Home);
    }

    #[test]
    fn names_and_colours() {
        assert_eq!(capitalise(" sam "), "Sam");
        assert_eq!(capitalise("ılgın"), "Ilgın");
        assert_eq!(capitalise(""), "");
        let p = |color| ProfileModel {
            color,
            ..Default::default()
        };
        assert_eq!(next_color(&[p(0)]), 1);
        assert_eq!(next_color(&[p(0), p(2)]), 1);
        assert_eq!(next_color(&(0..8).map(p).collect::<Vec<_>>()), 0);
    }

    fn next_ep() -> ember_data::model::NextEpisode {
        ember_data::model::NextEpisode {
            item: ember_data::model::ItemRef {
                source: ember_data::model::Source::Trex,
                kind: ember_data::model::Kind::Episode,
                id: "e2".into(),
            },
            show_title: "Show".into(),
            season: 2,
            episode: 5,
            title: "The Next One".into(),
            thumb: None,
        }
    }

    /// A headless Trex episode with the Up-next plan `play()` would make.
    fn playing_episode(s: &mut Shell, now: Instant, autoplay: bool) {
        let what = What::Vod(ItemRef {
            source: Source::Trex,
            kind: Kind::Episode,
            id: "e1".into(),
        });
        s.session = Some(Session::headless(what, LoadRequest::new(CLIP)).unwrap());
        s.stack.push(Layer::Osd(Box::new(Osd::new(
            PlaybackState::default(),
            now,
        ))));
        s.up_next = Some(UpNext {
            next: next_ep(),
            thumb: String::new(),
            clock: UpNextClock::new(autoplay),
        });
    }

    fn card(s: &mut Shell) -> Option<UpNextModel> {
        s.osd_mut().and_then(|o| o.state().up_next.clone())
    }

    #[test]
    fn the_up_next_card_shows_counts_down_and_cancels() {
        let (mut s, now) = shell();
        playing_episode(&mut s, now, true);
        let step = s
            .up_next
            .as_mut()
            .unwrap()
            .clock
            .on_position(1475.0, 1500.0, now);
        assert_eq!(step, Step::Show(10));
        assert!(s.up_next_step(step, now), "redraw for the card");
        let m = card(&mut s).expect("card in the OSD state");
        assert_eq!(
            (m.label.as_str(), m.title.as_str(), m.countdown),
            ("S2 · E5", "The Next One", Some(10))
        );
        assert!(
            s.next_deadline(now) <= now + Duration::from_secs(1),
            "the countdown's second is in the loop"
        );
        let t = now + Duration::from_secs(1);
        let step = s.up_next.as_mut().unwrap().clock.on_tick(t, false);
        s.up_next_step(step, t);
        assert_eq!(card(&mut s).unwrap().countdown, Some(9));
        // A real EOF now would advance; after Cancel it behaves as before.
        assert!(advances_at_end(true, s.up_next.as_ref()));
        assert!(
            !advances_at_end(false, s.up_next.as_ref()),
            "an error end never"
        );
        s.command(Command::CancelUpNext, now);
        assert_eq!(card(&mut s), None);
        assert!(!advances_at_end(true, s.up_next.as_ref()));
        s.key(Key::Stop, now);
        assert!(stopped(&s));
        assert!(s.up_next.is_none(), "the plan ends with the session");
    }

    #[test]
    fn eof_never_advances_without_the_card() {
        let (mut s, now) = shell();
        playing_episode(&mut s, now, true);
        assert!(
            !advances_at_end(true, s.up_next.as_ref()),
            "card never shown"
        );
        assert!(!advances_at_end(true, None), "not an episode / end of show");
        playing_episode(&mut s, now, false);
        let step = s
            .up_next
            .as_mut()
            .unwrap()
            .clock
            .on_position(1495.0, 1500.0, now);
        assert_eq!(step, Step::Nothing, "autoplay off");
        assert!(!advances_at_end(true, s.up_next.as_ref()));
        s.shutdown();
    }

    /// Trex show 7 with S1E1 ("101") and S1E2 ("102"); the shell is on Kids, with S1E1's
    /// Up-next plan pointing at S1E2.
    fn show_shell() -> (Shell, Instant, ProfileId) {
        let (mut store, kids) = two_profiles();
        let ep = |id: &str, episode| ember_data::store::write::TrexEpisodeRow {
            id: id.into(),
            season: 1,
            episode,
            duration_secs: 1500,
            ..Default::default()
        };
        store
            .put_trex_details(
                "show",
                "7",
                &serde_json::json!({}),
                Some(&[ep("101", 1), ep("102", 2)]),
            )
            .unwrap();
        let (mut s, now) = store_shell(store);
        s.command(Command::SelectProfile(kids.0), now);
        (s, now, kids)
    }

    fn s1e1() -> ember_data::model::ItemRef {
        ember_data::model::ItemRef {
            source: ember_data::model::Source::Trex,
            kind: ember_data::model::Kind::Episode,
            id: "101".into(),
        }
    }

    fn s1e1_watched(s: &Shell, p: ProfileId) -> bool {
        let show = ember_data::model::ItemRef {
            source: ember_data::model::Source::Trex,
            kind: ember_data::model::Kind::Show,
            id: "7".into(),
        };
        st(s).episodes(p, &show, 1).unwrap()[0].watched
    }

    /// The plan `play()` makes for S1E1, over a headless session of `load`.
    fn play_s1e1(s: &mut Shell, load: LoadRequest) {
        let next = st(s).next_episode(&s1e1()).unwrap().expect("S1E2 is next");
        let what = What::Vod(map::ui_ref(&s1e1()));
        s.session = Some(Session::headless(what, load).unwrap());
        s.stack.push(Layer::Osd(Box::new(Osd::new(
            PlaybackState::default(),
            Instant::now(),
        ))));
        s.up_next = Some(UpNext {
            next,
            thumb: String::new(),
            clock: UpNextClock::new(true),
        });
    }

    #[test]
    fn play_next_marks_the_episode_finished_for_the_active_profile_only() {
        let (mut s, now, kids) = show_shell();
        play_s1e1(&mut s, LoadRequest::new(CLIP));
        s.command(Command::PlayNext, now);
        // No Xtream account in the test: the next episode cannot start, so the player is gone.
        assert!(stopped(&s));
        assert!(s.up_next.is_none());
        assert_eq!(s.advances, 1);
        assert!(s1e1_watched(&s, kids), "S1E1 finished for Kids");
        assert!(!s1e1_watched(&s, ProfileId::DEFAULT), "not for Home");
    }

    #[test]
    fn the_card_shows_near_the_end_and_a_real_eof_moves_on() {
        let (mut s, _, kids) = show_shell();
        // 125 s clip, started 4 s before its end: inside the 30 s lead window.
        let clip = "av://lavfi:testsrc=duration=125:size=160x120:rate=25";
        play_s1e1(&mut s, LoadRequest::new(clip).start(121.0));
        let give_up = Instant::now() + Duration::from_secs(15);
        let mut card_seen = false;
        while s.session.is_some() && Instant::now() < give_up {
            s.pump(Instant::now());
            card_seen |= s.osd_mut().is_some_and(|o| o.state().up_next.is_some());
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(card_seen, "the card showed in the last 30 s");
        assert!(stopped(&s), "EOF ended the session");
        assert!(s.up_next.is_none());
        assert_eq!(s.advances, 1, "the EOF with the card up advanced");
        assert!(s1e1_watched(&s, kids));
    }

    #[test]
    fn an_eof_after_cancel_stops_as_before() {
        let (mut s, now, _) = show_shell();
        let clip = "av://lavfi:testsrc=duration=125:size=160x120:rate=25";
        play_s1e1(&mut s, LoadRequest::new(clip).start(121.0));
        s.command(Command::CancelUpNext, now);
        let give_up = Instant::now() + Duration::from_secs(15);
        while s.session.is_some() && Instant::now() < give_up {
            s.pump(Instant::now());
            assert!(s.osd_mut().is_none_or(|o| o.state().up_next.is_none()));
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(stopped(&s));
        assert_eq!(s.advances, 0, "no next episode after Cancel");
    }

    #[test]
    fn trex_search_answers_pages_from_the_sample() {
        let (mut s, now) = shell();
        press(
            &mut s,
            now,
            &[Key::Up, Key::Right, Key::Right, Key::Ok, Key::Down],
        );
        assert_eq!(s.page, Page::Trex);
        s.command(Command::Search("a".into()), now);
        assert!(s.trex.filter().is_active());
        assert!(!s.trex_answered.is_empty(), "the first page was served");
    }
}
