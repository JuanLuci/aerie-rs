//! OAuth device flow and refresh (spec 04, "Logging in").

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::{Error, OAUTH_BASE, Result, check};

/// OAuth client id and scopes a server logs in with.
pub const SERVER_CLIENT_ID: &str = "hytale-server";
pub const SERVER_SCOPES: &str = "openid offline auth:server";

/// OAuth client id and scopes of the game's launcher: the login that may
/// list and download client builds (the server's login is refused there).
pub const LAUNCHER_CLIENT_ID: &str = "hytale-launcher";
pub const LAUNCHER_SCOPES: &str = "openid offline auth:launcher";

#[derive(Clone, Debug, Deserialize)]
pub struct DeviceCode {
    pub device_code: String,
    /// What the person types on the verification page.
    pub user_code: String,
    pub verification_uri: String,
    /// Same page with the code already filled in: the link to show or open.
    pub verification_uri_complete: Option<String>,
    pub expires_in: u64,
    #[serde(default = "default_interval")]
    pub interval: u64,
}

fn default_interval() -> u64 {
    5
}

/// Tokens for one account. Keep them private: the refresh token is a login.
#[derive(Clone, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Unix seconds.
    pub expires_at: u64,
}

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tokens")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct TokenAnswer {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
    error: Option<String>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

impl Tokens {
    fn from_answer(a: TokenAnswer, old_refresh: Option<String>) -> Option<Self> {
        Some(Self {
            access_token: a.access_token?,
            refresh_token: a.refresh_token.or(old_refresh),
            expires_at: now() + a.expires_in.unwrap_or(3600),
        })
    }

    pub fn expires_soon(&self) -> bool {
        self.expires_at <= now() + 60
    }
}

pub struct OAuth {
    http: reqwest::Client,
    base: String,
    client_id: &'static str,
    scopes: &'static str,
}

impl OAuth {
    pub fn server(http: reqwest::Client) -> Self {
        Self {
            http,
            base: OAUTH_BASE.to_owned(),
            client_id: SERVER_CLIENT_ID,
            scopes: SERVER_SCOPES,
        }
    }

    /// The launcher's login (browser sign-in, see `crate::launcher`).
    pub fn launcher(http: reqwest::Client) -> Self {
        Self {
            http,
            base: OAUTH_BASE.to_owned(),
            client_id: LAUNCHER_CLIENT_ID,
            scopes: LAUNCHER_SCOPES,
        }
    }

    /// The login a saved account was made with (see `account::Saved::client`).
    pub fn for_client(http: reqwest::Client, client: Option<&str>) -> Self {
        match client {
            Some(LAUNCHER_CLIENT_ID) => Self::launcher(http),
            _ => Self::server(http),
        }
    }

    pub fn client_id(&self) -> &'static str {
        self.client_id
    }

    pub fn scopes(&self) -> &'static str {
        self.scopes
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// Trades an authorization code (with its PKCE verifier) for tokens.
    pub async fn exchange(&self, code: &str, verifier: &str, redirect: &str) -> Result<Tokens> {
        let r = self
            .http
            .post(format!("{}/token", self.base))
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", self.client_id),
                ("code", code),
                ("code_verifier", verifier),
                ("redirect_uri", redirect),
            ])
            .send()
            .await?;
        let a: TokenAnswer = check("code exchange", r).await?.json().await?;
        Tokens::from_answer(a, None).ok_or(Error::LoginRefused("no access token".into()))
    }

    /// The same flow against another service address (tests use a local one).
    pub fn with_base(mut self, base: impl Into<String>) -> Self {
        self.base = base.into();
        self
    }

    /// Step 1: get a code to show the person.
    pub async fn start(&self) -> Result<DeviceCode> {
        let r = self
            .http
            .post(format!("{}/device/auth", self.base))
            .form(&[("client_id", self.client_id), ("scope", self.scopes)])
            .send()
            .await?;
        Ok(check("device authorization", r).await?.json().await?)
    }

    /// Step 3: wait until the person has approved the code.
    ///
    /// Only the service's own answers end the wait (approved, refused,
    /// expired). A poll that fails on the way (no network, a connection cut
    /// while the app was in the background, a half answer, a server error)
    /// is not an answer: the next poll tries again, until the code expires.
    pub async fn wait(&self, code: &DeviceCode) -> Result<Tokens> {
        let deadline = now() + code.expires_in;
        let mut interval = code.interval.max(1);
        loop {
            tokio::time::sleep(Duration::from_secs(interval)).await;
            if now() > deadline {
                return Err(Error::LoginExpired);
            }
            let (status, a) = match self.poll(code).await {
                Ok(x) => x,
                Err(e) if e.is_transient() || matches!(e, Error::Json(_)) => {
                    debug!("sign-in poll failed ({e}); trying again");
                    continue;
                }
                Err(e) => return Err(e),
            };
            match a.error.as_deref() {
                Some("authorization_pending") => continue,
                Some("slow_down") => interval += 5,
                Some(e) => return Err(Error::LoginRefused(e.to_owned())),
                None if status.is_success() => {
                    return Tokens::from_answer(a, None)
                        .ok_or(Error::LoginRefused("no access token".into()));
                }
                None => return Err(Error::LoginRefused(format!("HTTP {status}"))),
            }
        }
    }

    /// One poll: the status and the parsed answer. A failed send, a cut
    /// body, an unreadable answer to a success, or a 5xx/408/429 are
    /// transient errors.
    async fn poll(&self, code: &DeviceCode) -> Result<(reqwest::StatusCode, TokenAnswer)> {
        let r = self
            .http
            .post(format!("{}/token", self.base))
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("client_id", self.client_id),
                ("device_code", code.device_code.as_str()),
            ])
            .send()
            .await?;
        let status = r.status();
        let body = r.bytes().await?;
        let transient_status = status.is_server_error() || matches!(status.as_u16(), 408 | 429);
        match serde_json::from_slice::<TokenAnswer>(&body) {
            // A real answer, unless the server said "try later" without a reason.
            Ok(a) if !(transient_status && a.error.is_none()) => Ok((status, a)),
            _ if transient_status => Err(Error::Status {
                what: "sign-in poll",
                status: status.as_u16(),
                body: String::new(),
            }),
            // Success with a body that does not parse: cut short.
            Err(e) if status.is_success() => Err(Error::Json(e)),
            Err(_) => Err(Error::LoginRefused(format!("HTTP {status}"))),
            Ok(_) => unreachable!(),
        }
    }

    pub async fn refresh(&self, tokens: &Tokens) -> Result<Tokens> {
        let refresh = tokens
            .refresh_token
            .clone()
            .ok_or(Error::LoginRefused("no refresh token".into()))?;
        let r = self
            .http
            .post(format!("{}/token", self.base))
            .form(&[
                ("grant_type", "refresh_token"),
                ("client_id", self.client_id),
                ("refresh_token", refresh.as_str()),
            ])
            .send()
            .await?;
        let a: TokenAnswer = check("token refresh", r).await?.json().await?;
        Tokens::from_answer(a, Some(refresh)).ok_or(Error::LoginRefused("no access token".into()))
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    /// What a fake token endpoint does with one request.
    enum Reply {
        /// Closes the connection without answering (the network went away).
        Drop,
        /// Sends the answer's head and half its body, then closes.
        Cut,
        Answer(u16, &'static str),
    }

    /// A local token endpoint that plays `script`, one entry per request,
    /// and then keeps answering "pending". Returns its base address and how
    /// many requests it has seen.
    async fn serve(script: Vec<Reply>) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = seen.clone();
        tokio::spawn(async move {
            let mut script = script.into_iter();
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let _ = s.read(&mut buf).await;
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let reply = script
                    .next()
                    .unwrap_or(Reply::Answer(400, r#"{"error":"authorization_pending"}"#));
                let text = match reply {
                    Reply::Drop => continue,
                    Reply::Cut => {
                        let body = r#"{"access_token":"tok","expires_in":3600}"#;
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                            body.len(),
                            &body[..body.len() / 2]
                        )
                    }
                    Reply::Answer(code, body) => format!(
                        "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    ),
                };
                let _ = s.write_all(text.as_bytes()).await;
                let _ = s.flush().await;
            }
        });
        (format!("http://{addr}"), seen)
    }

    fn code() -> DeviceCode {
        DeviceCode {
            device_code: "dc".into(),
            user_code: "ABCD".into(),
            verification_uri: "https://example.invalid/device".into(),
            verification_uri_complete: None,
            expires_in: 60,
            interval: 1,
        }
    }

    async fn wait_with(script: Vec<Reply>) -> (Result<Tokens>, usize) {
        let (base, seen) = serve(script).await;
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let oauth = OAuth::server(http).with_base(base);
        let r = oauth.wait(&code()).await;
        (r, seen.load(std::sync::atomic::Ordering::SeqCst))
    }

    const OK: Reply = Reply::Answer(200, r#"{"access_token":"tok","expires_in":3600}"#);

    #[tokio::test]
    async fn a_poll_lost_on_the_way_is_followed_by_another() {
        // A dropped connection, a cut answer, a server error, an answer that
        // is not JSON, then the approval.
        let (r, polls) = wait_with(vec![
            Reply::Drop,
            Reply::Cut,
            Reply::Answer(503, "unavailable"),
            Reply::Answer(200, "<html>"),
            OK,
        ])
        .await;
        assert_eq!(r.unwrap().access_token, "tok");
        assert_eq!(polls, 5);
    }

    #[tokio::test]
    async fn the_service_saying_no_still_ends_the_wait() {
        let (r, polls) = wait_with(vec![
            Reply::Drop,
            Reply::Answer(400, r#"{"error":"access_denied"}"#),
        ])
        .await;
        assert!(matches!(r, Err(Error::LoginRefused(e)) if e == "access_denied"));
        assert_eq!(polls, 2);
        let (r, _) = wait_with(vec![Reply::Answer(400, r#"{"error":"expired_token"}"#)]).await;
        assert!(matches!(r, Err(Error::LoginRefused(e)) if e == "expired_token"));
    }

    #[tokio::test]
    async fn waiting_without_a_network_ends_when_the_code_expires() {
        let mut c = code();
        c.expires_in = 2;
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        // Nothing listens on port 1: every poll fails to connect.
        let oauth = OAuth::server(http).with_base("http://127.0.0.1:1");
        assert!(matches!(oauth.wait(&c).await, Err(Error::LoginExpired)));
    }
}
