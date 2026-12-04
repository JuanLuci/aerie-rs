//! Hytale account login and session-service calls (spec 04).
//!
//! Pure Rust over HTTPS (rustls), no browser and nothing desktop-only, so the
//! same code runs in a dedicated server, in a server embedded in the phone app,
//! and later in the Aerie client. Logging in uses the OAuth device flow: the
//! person opens a link on any device (the phone's own browser is fine) and
//! types a short code.

pub mod account;
pub mod game;
pub mod jwt;
pub mod launcher;
pub mod oauth;
pub mod pwr;

use base64::Engine;
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const OAUTH_BASE: &str = "https://oauth.accounts.hytale.com/oauth2";
pub const SESSION_SERVICE: &str = "https://sessions.hytale.com";
pub const ACCOUNT_DATA: &str = "https://account-data.hytale.com";

/// Aerie says who it is; it does not pretend to be the official server.
pub const USER_AGENT: &str = concat!("AerieServer/", env!("CARGO_PKG_VERSION"));

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("{what} answered {status}: {body}")]
    Status {
        what: &'static str,
        status: u16,
        body: String,
    },
    #[error("login expired before it was completed")]
    LoginExpired,
    #[error("login was refused: {0}")]
    LoginRefused(String),
    #[error("account has no game profile")]
    NoProfile,
    #[error("token rejected: {0}")]
    BadToken(String),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("the game package is not the one announced: {0}")]
    BadPackage(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

impl Error {
    /// A failure of the connection or of the service, not an answer about
    /// the request: the same request may well work a little later (the phone
    /// lost its network while the app was in the background, the answer was
    /// cut, the service had a bad moment).
    pub fn is_transient(&self) -> bool {
        match self {
            Error::Http(_) | Error::Io(_) => true,
            Error::Status { status, .. } => *status >= 500 || *status == 408 || *status == 429,
            _ => false,
        }
    }
}

/// Whether a saved login is the official launcher's (the browser sign-in):
/// the account service answers it only on the launcher's own endpoints, and
/// only when the request says it comes from the launcher (`as_launcher`).
pub fn is_launcher(client: Option<&str>) -> bool {
    client == Some(oauth::LAUNCHER_CLIENT_ID)
}

static LAUNCHER_VERSION: tokio::sync::OnceCell<Option<String>> = tokio::sync::OnceCell::const_new();

/// The launcher's published version, asked once per run.
pub async fn launcher_version(http: &reqwest::Client) -> Option<String> {
    LAUNCHER_VERSION
        .get_or_init(|| game::launcher_version(http))
        .await
        .clone()
}

/// `req` with the launcher's user agent and version headers when `launcher`
/// (a launcher login's requests must carry them), unchanged otherwise.
pub async fn as_launcher(
    http: &reqwest::Client,
    req: reqwest::RequestBuilder,
    launcher: bool,
) -> reqwest::RequestBuilder {
    if !launcher {
        return req;
    }
    match launcher_version(http).await {
        Some(v) => req
            .header("User-Agent", format!("hytale-launcher/{v}"))
            .header("x-hytale-launcher-version", v)
            .header("x-hytale-launcher-branch", "release"),
        None => req.header("x-hytale-launcher-branch", "release"),
    }
}

pub fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .expect("http client")
}

/// `x5t#S256` of a certificate: SHA-256 of its DER bytes, base64url without padding.
pub fn cert_fingerprint(der: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(der))
}

async fn check(what: &'static str, r: reqwest::Response) -> Result<reqwest::Response> {
    if r.status().is_success() {
        Ok(r)
    } else {
        let status = r.status().as_u16();
        let body = r.text().await.unwrap_or_default();
        Err(Error::Status {
            what,
            status,
            body: body.chars().take(300).collect(),
        })
    }
}
