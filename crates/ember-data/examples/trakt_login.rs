//! One-time Trakt device login on this machine:
//!   cargo run -p ember-data --example trakt_login
//! Shows a code to enter at trakt.tv/activate and saves the token (mode 0600) at
//! `trakt.token_path`. Log in separately on every machine: Trakt rotates refresh tokens, so a
//! copied token file locks out whichever machine refreshes second.

use ember_data::clients::{http_client, trakt::Trakt};
use ember_data::config::Config;
use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = Config::load()?;
    for w in &cfg.warnings {
        eprintln!("warning: {w}");
    }
    let path = cfg.trakt_token_path();
    let trakt = Trakt::new(http_client(), &cfg.trakt, path.clone())
        .ok_or("trakt.client_id is not configured")?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let code = trakt.device_code().await?;
        println!(
            "\nOpen {} and enter the code:  {}\n",
            code.verification_url, code.user_code
        );
        let mut interval = Duration::from_secs(code.interval.max(1) as u64);
        let deadline = Instant::now() + Duration::from_secs(code.expires_in.max(60) as u64);
        while Instant::now() < deadline {
            tokio::time::sleep(interval).await;
            match trakt.poll_device_token(&code.device_code).await {
                Ok(true) => {
                    println!("Logged in. Token saved to {}.", path.display());
                    return Ok(());
                }
                Ok(false) => {}
                Err(e) if e.is_transient() => {
                    eprintln!("  (retrying: {e})");
                    interval += Duration::from_secs(1);
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err::<(), Box<dyn std::error::Error>>("code expired; run again".into())
    })
}
