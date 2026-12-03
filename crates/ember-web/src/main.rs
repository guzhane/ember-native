//! `ember-web` binary entrypoint.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ember_data::clients::http_client;
use ember_data::clients::jellyfin::Jellyfin;
use ember_data::clients::mdblist::Mdblist;
use ember_data::clients::xtream::Xtream;
use ember_data::config::Config;
use ember_data::store::Store;

use ember_web::router;
use ember_web::state::{AppState, StateOptions};

const USAGE: &str = "\
ember-web

Lightweight LAN JSON API, art/picon cache, and streaming media proxy for the LG webOS TV app.
Shares ember.db alongside ember.service (never runs background Trakt sync).

  --bind ADDR        address to listen on (default: 0.0.0.0:8097, env: EMBER_WEB_BIND)
  --web-dir DIR      optional static web directory served at / with index.html fallback
  --assets-dir DIR   optional assets directory serving /assets/fonts/* and /assets/icons/*
  --sample           serve built-in sample mockup library (no credentials required)
  --sample-dir DIR   sample mockup art directory
  --no-report        disable Jellyfin playback and watched-state reports
  --config PATH      explicit config.toml path (default: Config::load search order)
  -h, --help         show this help";

struct Args {
    bind: String,
    web_dir: Option<PathBuf>,
    assets_dir: Option<PathBuf>,
    sample: bool,
    sample_dir: String,
    no_report: bool,
    config: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let default_bind = std::env::var("EMBER_WEB_BIND")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "0.0.0.0:8097".to_string());
    let mut args = Args {
        bind: default_bind,
        web_dir: None,
        assets_dir: None,
        sample: false,
        sample_dir: concat!(env!("CARGO_MANIFEST_DIR"), "/../../../kodi-skin/design/img")
            .to_string(),
        no_report: false,
        config: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match a.as_str() {
            "--bind" => args.bind = value("--bind")?,
            "--web-dir" => args.web_dir = Some(PathBuf::from(value("--web-dir")?)),
            "--assets-dir" => args.assets_dir = Some(PathBuf::from(value("--assets-dir")?)),
            "--sample" => args.sample = true,
            "--sample-dir" => args.sample_dir = value("--sample-dir")?,
            "--no-report" => args.no_report = true,
            "--config" => args.config = Some(PathBuf::from(value("--config")?)),
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    Ok(args)
}

fn detect_assets_dir(explicit: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p);
    }
    let candidates = [
        PathBuf::from("assets"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets"),
    ];
    for c in candidates {
        if c.is_dir() {
            return Some(c);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("assets");
            if sibling.is_dir() {
                return Some(sibling);
            }
        }
    }
    None
}

fn load_config(path: Option<&Path>) -> Result<Config, String> {
    match path {
        Some(p) => {
            let mut cfg = Config::from_file(p).map_err(|e| e.to_string())?;
            cfg.apply_env(|k| std::env::var(k).ok());
            ember_data::text::set_provider_image_hosts(
                &cfg.xtream.image_mirror_hosts,
                &cfg.xtream.dead_image_hosts,
            );
            Ok(cfg)
        }
        None => Config::load().map_err(|e| e.to_string()),
    }
}

#[tokio::main]
async fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("ember-web: {e}\n");
            }
            eprintln!("{USAGE}");
            std::process::exit(if e.is_empty() { 0 } else { 2 });
        }
    };

    let addr: SocketAddr = match args.bind.parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("ember-web: invalid --bind '{}': {e}", args.bind);
            std::process::exit(2);
        }
    };

    let (cfg, store, jellyfin, xtream, mdblist) = if args.sample {
        let store = Store::open_in_memory().unwrap_or_else(|e| {
            eprintln!("ember-web: open_in_memory: {e}");
            std::process::exit(1);
        });
        (Config::default(), store, None, None, None)
    } else {
        let cfg = match load_config(args.config.as_deref()) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("ember-web: config: {e}");
                std::process::exit(1);
            }
        };
        for w in &cfg.warnings {
            eprintln!("ember-web: warning: {w}");
        }
        let db_path = cfg.db_path();
        let mut store = Store::open(&db_path).unwrap_or_else(|e| {
            eprintln!("ember-web: open {}: {e}", db_path.display());
            std::process::exit(1);
        });
        store = store.with_art_dir(cfg.art_dir());
        if !cfg.live.picon_dir.is_empty() {
            store = store.with_picon_dir(ember_data::config::expand(&cfg.live.picon_dir));
        }
        let _ = store.prepare_search();
        let _ = store.prepare_epg();

        let http = http_client();
        let mut jf = Jellyfin::new(http.clone(), &cfg.jellyfin);
        if let Some(j) = jf.as_mut() {
            let _ = tokio::time::timeout(Duration::from_secs(5), j.resolve()).await;
        }
        let xt = Xtream::new(http.clone(), &cfg.xtream);
        let mdb = if cfg.mdblist.api_url.is_empty() {
            Mdblist::new(http.clone(), &cfg.mdblist.api_key)
        } else {
            Mdblist::with_base(http.clone(), &cfg.mdblist.api_key, &cfg.mdblist.api_url)
        };
        (cfg, store, jf, xt, mdb)
    };

    let assets_dir = detect_assets_dir(args.assets_dir);
    let state = AppState::new(
        store,
        cfg,
        jellyfin,
        xtream,
        mdblist,
        StateOptions {
            sync_art_dir: None,
            ui_art_dir: None,
            web_dir: args.web_dir,
            assets_dir,
            sample: args.sample,
            sample_dir: args.sample_dir,
            no_report: args.no_report,
        },
    );

    // Background watcher: refreshes in-memory Trex search & EPG indices when ember.service
    // updates ember.db.
    if !state.sample {
        let watcher_state = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(30));
            interval.tick().await;
            loop {
                interval.tick().await;
                let st = watcher_state.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let store = st.store.lock().unwrap_or_else(|e| e.into_inner());
                    st.refresh_indices_if_changed(&store);
                })
                .await;
            }
        });
    }

    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("ember-web: bind {addr}: {e}");
            std::process::exit(1);
        }
    };
    eprintln!(
        "ember-web {} listening on http://{addr}{}",
        env!("CARGO_PKG_VERSION"),
        if state.sample { " (sample mode)" } else { "" }
    );

    let app = router(state);
    if let Err(e) = axum::serve(listener, app).await {
        eprintln!("ember-web: serve: {e}");
        std::process::exit(1);
    }
}
