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
pub mod pinpad;
pub mod profiles;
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
    /// The full-screen "Who's watching?" picker ([`profiles::ProfilePicker`]). `gate: true`
    /// is the startup gate (Back, Home and Menu do nothing until a profile is chosen);
    /// `gate: false` is Settings → Profile → Switch profile (Back closes it).
    Profiles { gate: bool },
    /// The PIN pad ([`pinpad::PinPad`]) for one purpose; `name` is the profile's display name
    /// for the "Enter PIN for Sam" title. Replies arrive as `Command::SubmitPin`.
    PinPad { purpose: PinPurpose, name: String },
    /// The on-screen keyboard in profile-name mode (`Keyboard::profile_name`), seeded with
    /// `text`. `profile: Some(id)` renames that profile (Done → `Command::RenameProfile`),
    /// `None` names a new one (Done → `Command::CreateProfile`).
    ProfileName { profile: Option<i64>, text: String },
}

/// What a PIN pad is collecting. Every variant carries the profile id it is about.
/// See [`pinpad`] for the stages each purpose walks through and the app's replies.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum PinPurpose {
    /// Picker → a profile with a PIN: enter it once.
    Unlock { profile: i64 },
    /// Settings → Set PIN (profile has none): new PIN, then confirm.
    Set { profile: i64 },
    /// Settings → Change PIN: current PIN, new PIN, confirm.
    Change { profile: i64 },
    /// Settings → Remove PIN: current PIN only.
    Remove { profile: i64 },
}

impl PinPurpose {
    pub fn profile(self) -> i64 {
        match self {
            PinPurpose::Unlock { profile }
            | PinPurpose::Set { profile }
            | PinPurpose::Change { profile }
            | PinPurpose::Remove { profile } => profile,
        }
    }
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
    // Profiles (profiles.rs, pinpad.rs, Settings → Profile)
    /// Make this profile active (picker OK on a profile without a PIN). The app persists it
    /// (`meta.active_profile`), closes the picker (and Settings), drops cached rows and
    /// reloads Home.
    SelectProfile(i64),
    /// A finished PIN pad entry; the app verifies / stores it and replies (see [`pinpad`]):
    /// - `Unlock`: `current` = the entered PIN, `new` = None. Right → close pad + picker,
    ///   select the profile; wrong → `PinPad::reject("Wrong PIN")`.
    /// - `Set`: `current` = None, `new` = the confirmed PIN → store it, close the pad.
    /// - `Change`: `current` + `new` (confirmed). Wrong current → `reject`; else store, close.
    /// - `Remove`: `current` only. Wrong → `reject`; else clear the PIN, close.
    ///
    /// Never log this command with `{:?}`: it carries PINs.
    SubmitPin {
        purpose: PinPurpose,
        current: Option<String>,
        new: Option<String>,
    },
    /// Name from the profile-name keyboard (trimmed, non-empty; the app capitalises the first
    /// letter). The app creates the profile with the next palette colour, closes the
    /// keyboard and refreshes Settings (`Settings::set_profiles`).
    CreateProfile { name: String },
    /// As `CreateProfile`, for an existing profile.
    RenameProfile { id: i64, name: String },
    /// Settings → Profile → Colour moved (Left / Right / OK); `color` is a palette index
    /// 0..8. Settings stays open (it already shows the new swatch).
    SetProfileColor { id: i64, color: u8 },
    /// Settings → Profile → Autoplay next episode toggled. Settings stays open.
    SetAutoplay { id: i64, on: bool },
    /// Settings → Profile → Default subtitles (`"en"` or `"tr"`).
    SetSubtitleLang { id: i64, lang: String },
    /// Settings → Profile → Delete profile → confirmed. Never sent for profile 1. Deleting
    /// the active profile switches to profile 1; Settings is refreshed or closed by the app.
    DeleteProfile(i64),
    // Up-next card (osd/upnext.rs)
    /// The card's "Play now": stop (records progress), mark the episode finished, play the
    /// next one — what the app also does itself when its countdown reaches 0. The app clears
    /// `PlaybackState::up_next` when it acts.
    PlayNext,
    /// "Cancel" / Back on the card: the app clears `up_next` and does not show the card again
    /// for this episode.
    CancelUpNext,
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
