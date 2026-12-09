//! The V1 screens beyond Home (SPEC §5.2-5.7), each a [`Screen`]: pure state + drawing,
//! no window, no GL setup, no data access. A screen owns a small view model (plain
//! structs filled by the app from `ember-data`, or by `sample()` for the gallery) and
//! reports what the user asked for through [`Outcome`]; the app shell does the rest
//! (navigation stack, top menu, playback, sync, UI sounds).
//!
//! Module ownership while the screens are being built in parallel: `lib.rs`, `widgets.rs`
//! and `gallery.rs` are shared and stable; each screen lives in its own module.

use std::time::Instant;

use ember_core::Key;
use ember_render::Renderer;

#[macro_use]
pub mod widgets;
pub mod gallery;

pub mod info;
pub mod jellyfin;
pub mod keyboard;
pub mod live;
pub mod osd;
pub mod settings;
pub mod trex;

/// Where an item comes from; the app maps this back to the right client.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Source {
    Jellyfin,
    Trex,
    Live,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Kind {
    Movie,
    Show,
    Season,
    Episode,
    Channel,
}

/// A stable reference to one playable or browsable thing.
#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub struct ItemRef {
    pub source: Source,
    pub kind: Kind,
    /// Source-specific id (Jellyfin item id, Xtream stream/series id, channel id).
    pub id: String,
}

/// What a screen wants after a key press.
#[derive(Clone, PartialEq, Debug)]
pub enum Outcome {
    /// The key did nothing here; the shell may use it (e.g. Up at the top edge of a page
    /// moves focus to the top menu, Back leaves the page).
    Ignored,
    /// State changed: redraw (the shell plays the cursor sound for moves).
    Changed,
    /// The screen consumed the key but nothing visible changed.
    Consumed,
    /// Leave this screen (pop it). Screens that have local state to clear first (search,
    /// filters, an open picker) clear it and return `Changed` instead.
    Back,
    /// Push another screen.
    Open(Route),
    /// Start or resume playback.
    Play(PlayRequest),
    /// An app-level action (settings, OSD transport, watched / My List toggles).
    Command(Command),
}

#[derive(Clone, PartialEq, Debug)]
pub enum Route {
    Info(ItemRef),
    /// Live TV: the channel grid of one category.
    LiveGroup(String),
    /// The on-screen keyboard, seeded with the current query; returns via `Command::Search`.
    Keyboard { title: String, text: String },
    Settings,
}

#[derive(Clone, PartialEq, Debug)]
pub struct PlayRequest {
    pub item: ItemRef,
    /// Resume position in seconds; `None` plays from the start.
    pub resume: Option<f64>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Command {
    SetWatched { item: ItemRef, watched: bool },
    SetMyList { item: ItemRef, on: bool },
    /// Text from the on-screen keyboard.
    Search(String),
    RefreshLibrary,
    SetAudioOutput(AudioOutput),
    /// Settings → Power → Turn off projector: projector + soundbar to standby over HDMI-CEC
    /// now (the appliance keeps running; the next remote key wakes them).
    DisplayStandby,
    Reboot,
    PowerOff,
    RestartEmber,
    // Playback OSD
    TogglePause,
    Stop,
    SeekRelative(f64),
    SetAudioTrack(i64),
    /// `None` turns subtitles off.
    SetSubtitleTrack(Option<i64>),
    /// Subtitles picker → "Find subtitles": ask Bazarr for subtitles of the playing item.
    FindSubtitles,
    ZapChannel(ItemRef),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AudioOutput {
    HdmiAuto,
    Passthrough,
    StereoPcm,
}

/// One screen. The event loop is event-driven: after `key`/`tick` it redraws only if they
/// returned a change or `animating` is true, and otherwise sleeps until `next_deadline`.
pub trait Screen {
    fn key(&mut self, key: Key, now: Instant) -> Outcome;

    /// Advance timers (auto-cycles, clock). True if a redraw is needed.
    fn tick(&mut self, _now: Instant) -> bool {
        false
    }

    /// True while a tween is still moving.
    fn animating(&self, now: Instant) -> bool;

    /// Next timer the loop must wake for, if any.
    fn next_deadline(&self, _now: Instant) -> Option<Instant> {
        None
    }

    /// Draw the whole 1920x1080 canvas. Page screens (Jellyfin, Trex, Live TV) leave the
    /// top 136 px for the shell's top menu; modal screens draw over what is below them.
    fn draw(&self, r: &mut Renderer, now: Instant);

    /// Page screens: the top-menu entry to show as current (see `widgets::top_menu`).
    fn page(&self) -> Option<widgets::Page> {
        None
    }

    /// True when the shell should keep drawing the screen below (modals, OSD over video).
    fn transparent(&self) -> bool {
        false
    }
}
