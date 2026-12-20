//! ember-data: configuration, the local SQLite store, the Jellyfin / Xtream ("Trex") /
//! Trakt / MDBList clients and the background sync engine (SPEC §5–§6).
//!
//! # Shape
//!
//! ```text
//!  UI thread                              ember-sync thread (own tokio runtime)
//!  ─────────                              ─────────────────────────────────────
//!  Store (read conn) ◄──── ember.db (WAL) ◄──── Store (write conn) ◄── clients::*
//!     │   home(), trex_search(), details()…        ▲
//!     │   record_progress(), toggle_my_list()      │ requests (non-blocking sends)
//!     └──────────── SyncHandle ────────────────────┘
//!                      ▲  on_change(Change) callback, called on the sync thread
//! ```
//!
//! The UI only ever reads SQLite: every query is local, bounded and returns plain owned
//! structs from [`model`]. All network work happens on the sync thread, which writes in short
//! transactions and then calls `on_change`; forward that to the UI loop and re-read.
//!
//! Two details keep the UI's own small writes (watch history, My List) from stalling on the
//! Pi's SD card: the Trex catalogue is double-buffered (sync fills the inactive generation in
//! 250-title transactions, then flips `meta.trex_gen`), and no connection auto-checkpoints the
//! WAL; the sync thread runs passive checkpoints instead ([`store::Store::checkpoint`]).
//!
//! # Typical use
//!
//! ```no_run
//! use ember_data::{config::Config, store::Store, sync::{SyncHandle, Change}, model::*};
//!
//! let cfg = Config::load()?;                              // refuses a group/world-readable file
//! let store = Store::open(&cfg.db_path())?.with_art_dir(cfg.art_dir());
//! store.prepare_search()?;                               // again on Change::Trex
//! let sync = SyncHandle::start(cfg.clone(), |c: Change| { /* proxy.send_event(c) */ })?;
//!
//! let me = ProfileId::DEFAULT;                            // user state is per profile
//! let home = store.home(me)?;                             // Spotlight + rows, all local
//! let mut q = TrexQuery::new(Kind::Movie);
//! q.text = "matrix".into();
//! let page = store.trex_search(me, &q)?;                  // in-memory index, paged, exact total
//! let info = store.details(me, &page.items[0].item)?.unwrap();
//! if info.stale { sync.fetch_details(info.item.clone()); } // redraw on Change::Details
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Public API
//!
//! - [`config`]: [`config::Config::load`] (`$EMBER_CONFIG`, `~/.config/ember/config.toml`,
//!   `/etc/ember/config.toml`; mode must be 0600-tight; `EMBER_*` env overrides for secrets),
//!   [`config::Config::scrub`]. `Debug` never prints secrets.
//! - [`mask`]: [`mask::mask_url`] hides `/live|movie|series/<user>/<pass>/`, `apikey=`,
//!   `password=`, `Bearer`/`Token="…"`; [`mask::scrub`] also replaces known secret values.
//! - [`model`]: [`model::ItemRef`] (source + kind + id), [`model::Card`], [`model::Row`],
//!   [`model::Spot`], [`model::Home`], [`model::Details`], [`model::Episode`],
//!   [`model::TrexQuery`] / [`model::Page`], [`model::LiveGroup`], [`model::Channel`],
//!   [`model::PlayTarget`], [`model::Programme`] / [`model::NowNext`] (Live TV guide).
//! - [`store::Store`] reads: `home`, `spotlight`, `continue_watching`,
//!   `my_list`, `jellyfin_wall`, `trex_browse`, `trex_categories`, `trex_years`,
//!   `prepare_search`, `trex_search`, `live_favourites`, `live_groups`, `live_channels`,
//!   `epg_now_next` (now/next for a channel list), `epg_schedule`, `prepare_epg`, `epg_synced`,
//!   `details`, `seasons`,
//!   `episodes`, `play_target`, `in_my_list`, `next_episode`, `last_sync`. Writes for the UI:
//!   `record_progress`, `mark_watched`, `mark_finished`, `toggle_my_list`. Every read or write
//!   of watch state / My List takes a [`model::ProfileId`]; profiles themselves: `profiles`,
//!   `create_profile`, `rename_profile`, `set_profile_color`, `set_profile_autoplay`,
//!   `set_profile_pin`, `check_profile_pin`, `delete_profile`. Bulk writes for sync live in
//!   [`store::write`].
//! - [`clients`]: [`clients::xtream::Xtream`] (categories, VOD/series/live listings,
//!   `get_vod_info`/`get_series_info` with a 7-day cache, credentialed `stream_url`),
//!   [`clients::jellyfin::Jellyfin`] (`resolve` checks `/System/Info/Public` and tries port 8096;
//!   10.9+ routes with a remembered fallback to `/Users/{id}/…`; items, Next Up, Resume,
//!   seasons/episodes, played state,
//!   `/Sessions/Playing*` reports, `stream_url` + `auth_header`),
//!   [`clients::trakt::Trakt`] (weekly most-watched, trending, related, history, watched,
//!   device login; single-flight refresh that saves the rotated token before use),
//!   [`clients::mdblist::Mdblist`] (ratings, 7-day cache, 900/day budget).
//! - [`epg`]: Live TV guide from `get_short_epg` (base64 titles, UTC timestamps, overlap
//!   rules for now/next), [`epg::local_clock`] / [`model::Programme::span`] for
//!   `"21:00 – 22:00"`, [`epg::valid_until`] (when to re-query).
//! - [`sync::SyncHandle`]: `start`, `refresh_all`, `refresh_continue`, `refresh_epg`, `fetch_details`,
//!   `mark_watched`, `playback`, `status`, `shutdown`; [`sync::Change`] notifications.
//! - [`rows`]: Spotlight / Trending / New rules (used by sync).
//! - [`catalogue`]: Xtream listings → catalogue rows, sanity check, live groups.
//! - [`art`]: `~/.cache/ember/art/` download (content-type extension, atomic) and pruning.
//! - [`text`]: title normalisation and matching keys, TMDb size rewrites (`w185` walls),
//!   file-info lines (`1080p · Dolby Digital+ 5.1`), channel keys, ISO-8601 parsing.
//!
//! # Rules carried over from the Kodi implementation
//!
//! Title normalisation/matching, category prefix and CAM/4K ranking, catalogue sanity check,
//! one copy per title in unfiltered searches, watch history (≥ 30 s to record, ≥ 92 % finished,
//! Trex: latest episode per show; Jellyfin: one record per episode; Mark watched/unwatched
//! semantics), Jellyfin next-episode choice,
//! Spotlight (Trakt weekly matched Jellyfin-first, alternating with fresh Jellyfin additions,
//! daily rotation), Trex Trending / New rows (Trakt weekly matched to Trex, New skips what is
//! trending), Home row order (My List, Continue watching, Trending movies/shows, New
//! movies/shows), whole rows of 8, MDBList daily budget.

pub mod art;
pub mod catalogue;
pub mod clients;
pub mod config;
pub mod discover;
pub mod epg;
pub mod import;
pub mod mask;
pub mod model;
pub mod people;
pub mod rows;
pub mod store;
pub mod sync;
pub mod text;
