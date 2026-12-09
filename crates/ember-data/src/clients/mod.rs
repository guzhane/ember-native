//! Async HTTP clients (tokio + reqwest/rustls). Every error message is masked with
//! [`crate::mask::mask_url`] before it leaves this module: `reqwest::Error` prints the request
//! URL, which for Xtream and MDBList carries credentials.

pub mod bazarr;
pub mod jellyfin;
pub mod mdblist;
pub mod opensubtitles;
pub mod trakt;
pub mod xtream;

use std::fmt;
use std::time::Duration;

/// Client failure. Never contains a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientError {
    /// Non-success HTTP status from `service`.
    Status { service: &'static str, status: u16 },
    /// Connection, timeout or TLS failure (masked message).
    Network {
        service: &'static str,
        message: String,
    },
    /// The response was not the JSON we expected.
    Decode {
        service: &'static str,
        message: String,
    },
    /// Authentication is missing or was rejected and needs the owner (e.g. Trakt login).
    Auth(String),
}

impl ClientError {
    /// Worth retrying: network trouble or a 5xx/429 from the server. Never a 4xx auth error.
    pub fn is_transient(&self) -> bool {
        match self {
            ClientError::Network { .. } => true,
            ClientError::Status { status, .. } => *status >= 500 || *status == 429,
            _ => false,
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            ClientError::Status { status, .. } => Some(*status),
            _ => None,
        }
    }
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClientError::Status { service, status } => write!(f, "{service}: HTTP {status}"),
            ClientError::Network { service, message } => write!(f, "{service}: {message}"),
            ClientError::Decode { service, message } => {
                write!(f, "{service}: bad response: {message}")
            }
            ClientError::Auth(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for ClientError {}

pub type Result<T> = std::result::Result<T, ClientError>;

/// Shared HTTP client: rustls, connect/read timeouts, a neutral user agent.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("ember-native/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120))
        .build()
        .expect("reqwest client")
}

pub(crate) fn net_err(service: &'static str, e: reqwest::Error) -> ClientError {
    // Drop the URL entirely when reqwest has one, then mask whatever is left.
    let e = e.without_url();
    let kind = if e.is_timeout() {
        "timed out"
    } else if e.is_connect() {
        "connection failed"
    } else {
        ""
    };
    let message = if kind.is_empty() {
        crate::mask::mask_url(&e.to_string())
    } else {
        kind.to_string()
    };
    ClientError::Network { service, message }
}

/// Sends `req` and decodes a JSON body; non-2xx becomes [`ClientError::Status`].
pub(crate) async fn send_json<T: serde::de::DeserializeOwned>(
    service: &'static str,
    req: reqwest::RequestBuilder,
) -> Result<T> {
    let resp = req.send().await.map_err(|e| net_err(service, e))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(ClientError::Status {
            service,
            status: status.as_u16(),
        });
    }
    let bytes = resp.bytes().await.map_err(|e| net_err(service, e))?;
    serde_json::from_slice(&bytes).map_err(|e| ClientError::Decode {
        service,
        message: e.to_string(),
    })
}

/// Sends `req` and only checks the status (POST/DELETE without a useful body).
pub(crate) async fn send_ok(service: &'static str, req: reqwest::RequestBuilder) -> Result<()> {
    let resp = req.send().await.map_err(|e| net_err(service, e))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(ClientError::Status {
            service,
            status: status.as_u16(),
        });
    }
    Ok(())
}

/// Retries `f` on transient errors, `tries` attempts in all, sleeping `backoff * attempt`.
pub(crate) async fn retry<T, F, Fut>(tries: u32, backoff: Duration, mut f: F) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
{
    let mut attempt = 0;
    loop {
        attempt += 1;
        match f().await {
            Err(e) if e.is_transient() && attempt < tries => {
                tokio::time::sleep(backoff * attempt).await
            }
            other => return other,
        }
    }
}
