//! `config.toml` loading (SPEC §6 "Configuration & Secrets").
//!
//! Search order: `$EMBER_CONFIG` (must exist when set), `$XDG_CONFIG_HOME/ember/config.toml`
//! (default `~/.config/ember/config.toml`), `/etc/ember/config.toml`. No file at all is fine: every
//! source is then disabled and the app runs on whatever is already in `ember.db`.
//!
//! The file holds secrets, so a file readable or writable by group/other is refused (an execute
//! bit alone only warns). Secrets can also come from the environment, which wins over the file:
//! `EMBER_JELLYFIN_URL`, `EMBER_JELLYFIN_TOKEN`, `EMBER_JELLYFIN_USER_ID`, `EMBER_XTREAM_BASE_URL`,
//! `EMBER_XTREAM_USERNAME`, `EMBER_XTREAM_PASSWORD`, `EMBER_MDBLIST_API_KEY`,
//! `EMBER_TRAKT_CLIENT_ID`, `EMBER_TRAKT_CLIENT_SECRET`, `EMBER_TRAKT_TOKEN_PATH`.
//!
//! ```toml
//! [jellyfin]
//! url = "http://192.168.1.10:8096"
//! token = "…"            # API key or user access token
//! user_id = "…"
//! libraries = ["Movies", "Shows"]   # optional allow-list of library (view) names; empty: all
//!
//! [xtream]
//! base_url = "http://provider:8080"
//! username = "…"
//! password = "…"
//! lang_prefix = "EN"      # optional: only categories starting with |EN| / EN -
//! cam_categories = ["2043"]
//! new_movie_category = "" # optional: the provider's "new releases" category ids
//! new_show_category = ""
//! image_mirror_hosts = ["198.51.100.20"]  # optional: provider hosts serving TMDb images by id
//! dead_image_hosts = ["198.51.100."]      # optional: provider image hosts to drop (prefix ends in .)
//!
//! [mdblist]
//! api_key = "…"
//!
//! [trakt]
//! client_id = "…"
//! client_secret = ""      # only for a confidential Trakt app
//! token_path = "~/.config/ember/trakt_token.json"
//!
//! [live]
//! favourites = ["Sky Sports F1", "BBC One"]   # matched by normalised channel name
//! picon_dir = "/usr/share/ember/picons"        # <channel_key>.png
//! groups = [                                   # optional curated grid, in order
//!   { category = "UK| NEWS", label = "News" },
//! ]
//!
//! [display]
//! idle_standby_mins = 15  # menus idle this long → projector + soundbar to standby (HDMI-CEC);
//!                         # 0 disables. Never while a video plays (paused counts as playing).
//!
//! [paths]                 # optional overrides
//! db = "~/.local/share/ember/ember.db"
//! art_dir = "~/.cache/ember/art"
//! ```

use serde::Deserialize;
use std::fmt;
use std::path::{Path, PathBuf};

fn de_string_or_seq<'de, D>(de: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    Ok(match OneOrMany::deserialize(de)? {
        OneOrMany::One(s) => s,
        OneOrMany::Many(v) => v
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(","),
    })
}

/// Jellyfin server access.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct JellyfinConfig {
    pub url: String,
    pub token: String,
    pub user_id: String,
    /// Library (user view) names to sync, case-insensitive; empty = every library. Items of
    /// other libraries (e.g. a second copy of the films with other-language metadata) are
    /// ignored everywhere and purged by the next library sync. Client-side only.
    pub libraries: Vec<String>,
}

/// Xtream Codes ("Trex") provider access and catalogue options.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct XtreamConfig {
    pub base_url: String,
    pub username: String,
    pub password: String,
    /// Only categories whose name starts with this prefix (or comma-separated list of prefixes)
    /// are indexed (empty: all). Accepts either a string (`"EN"`) or a list (`["EN", "TR"]`).
    #[serde(deserialize_with = "de_string_or_seq")]
    pub lang_prefix: String,
    /// Category ids whose copies count as CAM (ranked last, never in Spotlight).
    pub cam_categories: Vec<String>,
    pub new_movie_category: String,
    pub new_show_category: String,
    /// A catalogue sync with fewer titles than this is rejected (provider/auth problem).
    pub min_movies: u32,
    pub min_series: u32,
    /// The provider's TMDb image mirror hosts (host, or a prefix ending in `.`): their
    /// `/images/<tmdb id>.jpg` URLs are rewritten to TMDb's own sized images.
    pub image_mirror_hosts: Vec<String>,
    /// Provider image hosts that no longer answer: their URLs are dropped.
    pub dead_image_hosts: Vec<String>,
}

/// MDBList ratings.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct MdblistConfig {
    pub api_key: String,
    /// API base override (tests, proxies); default `https://api.mdblist.com`.
    pub api_url: String,
}

/// Trakt app credentials and the device-login token file.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct TraktConfig {
    pub client_id: String,
    pub client_secret: String,
    pub token_path: String,
    /// API base override (tests, proxies); default `https://api.trakt.tv`.
    pub api_url: String,
}

/// Bazarr subtitle search.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct BazarrConfig {
    pub url: String,
    pub api_key: String,
    /// Optional ISO 639-1 fallback language codes used only if Bazarr reports no missing_subtitles.
    pub languages: Vec<String>,
}

/// Live TV favourites.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct LiveConfig {
    /// Favourite channel names, in row order: exact provider names (`TR| TRT 1 HD`), else the
    /// name without its country prefix, else [`crate::text::channel_key`].
    pub favourites: Vec<String>,
    /// Directory of local transparent picons named `<channel_key>.png`.
    pub picon_dir: String,
    /// Curated category grid, in order. Empty: every provider category is shown.
    pub groups: Vec<LiveGroupConfig>,
}

/// One curated Live TV group: a provider category shown under its own label.
///
/// ```toml
/// [[live.groups]]
/// category = "TR| HABER KANALLARI"   # provider category name or id
/// label = "Haber"
/// ```
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct LiveGroupConfig {
    pub category: String,
    /// Display name (default: the provider's category name).
    pub label: String,
}

/// Display power (SPEC §5 "Display power").
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DisplayConfig {
    /// Minutes without remote input on the menus before the projector and soundbar are put
    /// into standby over HDMI-CEC; 0 disables. Never counts down while a video plays.
    pub idle_standby_mins: u32,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        DisplayConfig {
            idle_standby_mins: 15,
        }
    }
}

/// Optional path overrides.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct PathsConfig {
    pub db: String,
    pub art_dir: String,
}

/// The whole configuration. `Debug` never prints secrets or server hosts (the provider host
/// is treated as a secret too).
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub jellyfin: JellyfinConfig,
    pub xtream: XtreamConfig,
    pub mdblist: MdblistConfig,
    pub trakt: TraktConfig,
    pub bazarr: BazarrConfig,
    pub live: LiveConfig,
    pub display: DisplayConfig,
    pub paths: PathsConfig,
    /// The file this was loaded from (`None`: no file, environment only).
    #[serde(skip)]
    pub source: Option<PathBuf>,
    /// Non-fatal problems found while loading (e.g. an executable bit on the file).
    #[serde(skip)]
    pub warnings: Vec<String>,
}

/// Why the configuration could not be loaded. Messages never contain secret values.
#[derive(Debug)]
pub enum ConfigError {
    /// `$EMBER_CONFIG` names a file that does not exist.
    Missing(PathBuf),
    /// The file is readable or writable by group/other.
    Permissions {
        path: PathBuf,
        mode: u32,
    },
    Io(PathBuf, std::io::Error),
    /// TOML syntax or type error (the message names the key, never the value).
    Parse(PathBuf, String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Missing(p) => write!(
                f,
                "EMBER_CONFIG points at {}, which does not exist",
                p.display()
            ),
            ConfigError::Permissions { path, mode } => write!(
                f,
                "{} has mode {:04o}; it holds secrets, so run: chmod 600 {}",
                path.display(),
                mode & 0o7777,
                path.display()
            ),
            ConfigError::Io(p, e) => write!(f, "{}: {e}", p.display()),
            ConfigError::Parse(p, e) => write!(f, "{}: {e}", p.display()),
        }
    }
}

impl std::error::Error for ConfigError {}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/root"))
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home().join(fallback),
    }
}

/// Expands a leading `~/`.
pub fn expand(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(p),
    }
}

impl Config {
    /// Loads from the search order above and applies environment overrides.
    pub fn load() -> Result<Config, ConfigError> {
        let explicit = std::env::var_os("EMBER_CONFIG")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let path = match explicit {
            Some(p) if !p.exists() => return Err(ConfigError::Missing(p)),
            Some(p) => Some(p),
            None => [
                xdg("XDG_CONFIG_HOME", ".config").join("ember/config.toml"),
                PathBuf::from("/etc/ember/config.toml"),
            ]
            .into_iter()
            .find(|p| p.exists()),
        };
        let mut cfg = match path {
            Some(p) => Config::from_file(&p)?,
            None => Config::default(),
        };
        cfg.apply_env(|k| std::env::var(k).ok());
        crate::text::set_provider_image_hosts(
            &cfg.xtream.image_mirror_hosts,
            &cfg.xtream.dead_image_hosts,
        );
        Ok(cfg)
    }

    /// Parses one file after checking its permissions (no environment overrides).
    pub fn from_file(path: &Path) -> Result<Config, ConfigError> {
        let mut warnings = Vec::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path)
                .map_err(|e| ConfigError::Io(path.into(), e))?
                .permissions()
                .mode();
            if mode & 0o066 != 0 {
                return Err(ConfigError::Permissions {
                    path: path.into(),
                    mode,
                });
            }
            if mode & 0o111 != 0 {
                warnings.push(format!(
                    "{} has mode {:04o}; 0600 is expected",
                    path.display(),
                    mode & 0o7777
                ));
            }
        }
        let text = std::fs::read_to_string(path).map_err(|e| ConfigError::Io(path.into(), e))?;
        let mut cfg = Config::parse(&text).map_err(|e| ConfigError::Parse(path.into(), e))?;
        cfg.source = Some(path.into());
        cfg.warnings = warnings;
        Ok(cfg)
    }

    /// Parses TOML text. The error names the offending key and position but never echoes the
    /// value (toml's default message quotes the source line, which may hold a password).
    pub fn parse(text: &str) -> Result<Config, String> {
        toml::from_str::<Config>(text).map_err(|e| {
            let at = e.span().map(|s| {
                let line = text[..s.start.min(text.len())].lines().count().max(1);
                format!(" (line {line})")
            });
            // Type errors quote the offending value (`integer `1234``): drop quoted spans.
            let quoted = regex_lite::Regex::new(r#"`[^`]*`|"[^"]*"|'[^']*'"#).unwrap();
            format!(
                "invalid config{}: {}",
                at.unwrap_or_default(),
                quoted.replace_all(e.message(), "…")
            )
        })
    }

    /// Applies `EMBER_*` overrides through `get` (injectable for tests).
    pub fn apply_env(&mut self, get: impl Fn(&str) -> Option<String>) {
        let set = |field: &mut String, key: &str| {
            if let Some(v) = get(key).filter(|v| !v.trim().is_empty()) {
                *field = v.trim().to_string();
            }
        };
        set(&mut self.jellyfin.url, "EMBER_JELLYFIN_URL");
        set(&mut self.jellyfin.token, "EMBER_JELLYFIN_TOKEN");
        set(&mut self.jellyfin.user_id, "EMBER_JELLYFIN_USER_ID");
        set(&mut self.xtream.base_url, "EMBER_XTREAM_BASE_URL");
        set(&mut self.xtream.username, "EMBER_XTREAM_USERNAME");
        set(&mut self.xtream.password, "EMBER_XTREAM_PASSWORD");
        set(&mut self.mdblist.api_key, "EMBER_MDBLIST_API_KEY");
        set(&mut self.trakt.client_id, "EMBER_TRAKT_CLIENT_ID");
        set(&mut self.trakt.client_secret, "EMBER_TRAKT_CLIENT_SECRET");
        set(&mut self.trakt.token_path, "EMBER_TRAKT_TOKEN_PATH");
        set(&mut self.bazarr.url, "EMBER_BAZARR_URL");
        set(&mut self.bazarr.api_key, "EMBER_BAZARR_API_KEY");
    }

    pub fn jellyfin_enabled(&self) -> bool {
        !self.jellyfin.url.is_empty()
            && !self.jellyfin.token.is_empty()
            && !self.jellyfin.user_id.is_empty()
    }

    pub fn xtream_enabled(&self) -> bool {
        !self.xtream.base_url.is_empty()
            && !self.xtream.username.is_empty()
            && !self.xtream.password.is_empty()
    }

    pub fn trakt_enabled(&self) -> bool {
        !self.trakt.client_id.is_empty()
    }

    pub fn bazarr_enabled(&self) -> bool {
        !self.bazarr.url.is_empty() && !self.bazarr.api_key.is_empty()
    }

    /// `ember.db` location: `paths.db`, else `$XDG_DATA_HOME/ember/ember.db`.
    pub fn db_path(&self) -> PathBuf {
        if self.paths.db.is_empty() {
            xdg("XDG_DATA_HOME", ".local/share").join("ember/ember.db")
        } else {
            expand(&self.paths.db)
        }
    }

    /// Art cache: `paths.art_dir`, else `$XDG_CACHE_HOME/ember/art` (`~/.cache/ember/art`).
    pub fn art_dir(&self) -> PathBuf {
        if self.paths.art_dir.is_empty() {
            xdg("XDG_CACHE_HOME", ".cache").join("ember/art")
        } else {
            expand(&self.paths.art_dir)
        }
    }

    /// Trakt device token file: `trakt.token_path`, else `~/.config/ember/trakt_token.json`.
    pub fn trakt_token_path(&self) -> PathBuf {
        if self.trakt.token_path.is_empty() {
            xdg("XDG_CONFIG_HOME", ".config").join("ember/trakt_token.json")
        } else {
            expand(&self.trakt.token_path)
        }
    }

    /// Every secret value, for [`crate::mask::scrub`].
    pub fn secrets(&self) -> Vec<&str> {
        // The provider host identifies the account's provider: treat it like a credential.
        let host = self
            .xtream
            .base_url
            .split("://")
            .nth(1)
            .and_then(|r| r.split(['/', ':']).next())
            .unwrap_or("");
        [
            self.jellyfin.token.as_str(),
            self.xtream.base_url.trim_end_matches('/'),
            host,
            self.xtream.username.as_str(),
            self.xtream.password.as_str(),
            self.mdblist.api_key.as_str(),
            self.trakt.client_id.as_str(),
            self.trakt.client_secret.as_str(),
            self.bazarr.api_key.as_str(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect()
    }

    /// Masks URLs and every configured secret value in `text`.
    pub fn scrub(&self, text: &str) -> String {
        crate::mask::scrub(text, &self.secrets())
    }
}

fn set_or_not(s: &str) -> &'static str {
    if s.is_empty() {
        "<unset>"
    } else {
        "<set>"
    }
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("source", &self.source)
            .field("jellyfin.url", &set_or_not(&self.jellyfin.url))
            .field("jellyfin.token", &set_or_not(&self.jellyfin.token))
            .field("jellyfin.user_id", &set_or_not(&self.jellyfin.user_id))
            .field("xtream.base_url", &set_or_not(&self.xtream.base_url))
            .field("xtream.username", &set_or_not(&self.xtream.username))
            .field("xtream.password", &set_or_not(&self.xtream.password))
            .field("xtream.lang_prefix", &self.xtream.lang_prefix)
            .field("mdblist.api_key", &set_or_not(&self.mdblist.api_key))
            .field("trakt.client_id", &set_or_not(&self.trakt.client_id))
            .field(
                "trakt.client_secret",
                &set_or_not(&self.trakt.client_secret),
            )
            .field("trakt.token_path", &self.trakt_token_path())
            .field("bazarr.url", &set_or_not(&self.bazarr.url))
            .field("bazarr.api_key", &set_or_not(&self.bazarr.api_key))
            .field("live.favourites", &self.live.favourites.len())
            .field("live.groups", &self.live.groups.len())
            .field("display.idle_standby_mins", &self.display.idle_standby_mins)
            .field("warnings", &self.warnings)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const SAMPLE: &str = r#"
[jellyfin]
url = "http://jfhost.lan:8096"
token = "jf-token-123"
user_id = "u1"

[xtream]
base_url = "http://provider-host.example:8080"
username = "alice"
password = "pw-secret-9"
cam_categories = ["7"]

[mdblist]
api_key = "mdb-key-555"

[trakt]
client_id = "cid-777"
"#;

    fn write(mode: u32) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        std::fs::write(&p, SAMPLE).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        (dir, p)
    }

    #[test]
    fn loads_private_file() {
        let (_d, p) = write(0o600);
        let c = Config::from_file(&p).unwrap();
        assert!(c.jellyfin_enabled() && c.xtream_enabled() && c.trakt_enabled());
        assert_eq!(c.xtream.cam_categories, vec!["7"]);
        assert!(c.warnings.is_empty());
    }

    #[test]
    fn refuses_group_or_world_readable() {
        for mode in [0o644, 0o640, 0o604, 0o620] {
            let (_d, p) = write(mode);
            let e = Config::from_file(&p).unwrap_err();
            assert!(matches!(e, ConfigError::Permissions { .. }), "{mode:o}");
            assert!(e.to_string().contains("chmod 600"));
        }
    }

    #[test]
    fn warns_on_exec_bits() {
        let (_d, p) = write(0o700);
        let c = Config::from_file(&p).unwrap();
        assert_eq!(c.warnings.len(), 1);
    }

    #[test]
    fn env_overrides_win() {
        let (_d, p) = write(0o600);
        let mut c = Config::from_file(&p).unwrap();
        c.apply_env(|k| (k == "EMBER_XTREAM_PASSWORD").then(|| "from-env".to_string()));
        assert_eq!(c.xtream.password, "from-env");
        assert_eq!(c.xtream.username, "alice");
    }

    #[test]
    fn debug_and_errors_never_show_secrets() {
        let (_d, p) = write(0o600);
        let c = Config::from_file(&p).unwrap();
        let dbg = format!("{c:?}");
        for s in [
            "jf-token-123",
            "alice",
            "pw-secret-9",
            "mdb-key-555",
            "cid-777",
            "provider-host",
            "jfhost",
        ] {
            assert!(!dbg.contains(s), "{s} leaked in {dbg}");
        }
        let bad = "[xtream]\npassword = 12345678\n";
        let e = Config::parse(bad).unwrap_err();
        assert!(!e.contains("12345678"), "{e}");
        assert!(e.contains("line 2"), "{e}");
        let scrubbed = c.scrub(
            "GET http://provider-host.example:8080/player_api.php?x=1 user alice pass pw-secret-9",
        );
        assert!(
            !scrubbed.contains("alice")
                && !scrubbed.contains("pw-secret-9")
                && !scrubbed.contains("provider-host"),
            "{scrubbed}"
        );
    }

    #[test]
    fn empty_config_disables_everything() {
        let c = Config::parse("").unwrap();
        assert!(!c.jellyfin_enabled() && !c.xtream_enabled() && !c.trakt_enabled());
        assert!(c.db_path().ends_with("ember/ember.db"));
        assert_eq!(
            c.display.idle_standby_mins, 15,
            "standby after 15 idle minutes"
        );
        assert_eq!(Config::default().display.idle_standby_mins, 15);
    }

    #[test]
    fn display_idle_standby() {
        let c = Config::parse("[display]\nidle_standby_mins = 0\n").unwrap();
        assert_eq!(c.display.idle_standby_mins, 0, "0 disables");
        let c = Config::parse("[display]\nidle_standby_mins = 30\n").unwrap();
        assert_eq!(c.display.idle_standby_mins, 30);
        let c = Config::parse("[display]\n").unwrap();
        assert_eq!(c.display.idle_standby_mins, 15);
    }

    #[test]
    fn bazarr_config_env_and_redaction() {
        let mut c = Config::parse(
            r#"
[bazarr]
url = "http://bazarr-host.lan:6767"
api_key = "bazarr-secret-key"
languages = ["en", "de"]
"#,
        )
        .unwrap();
        assert!(c.bazarr_enabled());
        assert_eq!(c.bazarr.languages, vec!["en", "de"]);

        let dbg = format!("{c:?}");
        assert!(!dbg.contains("bazarr-host"), "url leaked in {dbg}");
        assert!(!dbg.contains("bazarr-secret-key"), "key leaked in {dbg}");

        let scrubbed = c.scrub("POST http://bazarr-host.lan:6767/api?k=bazarr-secret-key");
        assert!(!scrubbed.contains("bazarr-secret-key"), "{scrubbed}");

        c.apply_env(|k| match k {
            "EMBER_BAZARR_URL" => Some("http://override:6767".into()),
            "EMBER_BAZARR_API_KEY" => Some("env-key".into()),
            _ => None,
        });
        assert_eq!(c.bazarr.url, "http://override:6767");
        assert_eq!(c.bazarr.api_key, "env-key");

        let empty = Config::parse("").unwrap();
        assert!(!empty.bazarr_enabled());
    }
}
