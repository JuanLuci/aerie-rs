//! The server's own Hytale account: the `login` command and the game session
//! kept fresh while the server runs (spec 04).

use std::{path::Path, sync::Arc, time::Duration};

use aerie_auth::account::{self, GameSession, Saved};
use aerie_auth::jwt::TokenVerifier;
use aerie_auth::oauth::OAuth;
use anyhow::{Context, Result, bail};
use tokio::sync::RwLock;
use tracing::{info, warn};

/// How often the game session is renewed. The official server renews 5
/// minutes before expiry; a fixed half-hour keeps Aerie well inside that.
const SESSION_REFRESH: Duration = Duration::from_secs(30 * 60);

/// How often the account's own login (OAuth) is renewed while the server
/// runs, so that it stays good for days without a manual login.
const LOGIN_REFRESH: Duration = Duration::from_secs(12 * 60 * 60);

/// A saved game session is used at start, without the network, when it
/// still has at least this long to go.
const SAVED_SESSION_MIN: i64 = 5 * 60;

pub struct ServerAccount {
    pub http: reqwest::Client,
    pub verifier: TokenVerifier,
    session: RwLock<GameSession>,
    /// Random per run; players' access tokens are issued for it.
    pub audience: String,
    /// `x5t#S256` of this server's TLS certificate.
    pub cert_fingerprint: String,
}

/// A few tries of `f`, 5 s apart: mobile connections drop for a moment now
/// and then.
async fn retry<T, F, Fut>(what: &str, mut f: F) -> Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = aerie_auth::Result<T>>,
{
    let mut tries = 0;
    loop {
        tries += 1;
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) if tries < 5 => {
                warn!("{what} failed ({e:#}); retrying in 5 s");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Err(e) => return Err(e).context(what.to_owned()),
        }
    }
}

/// A fresh game session from the saved login (renewing the login first
/// when it is about to end), saved with it.
async fn open_session(
    http: &reqwest::Client,
    path: &Path,
    saved: &mut Saved,
) -> Result<GameSession> {
    let oauth = OAuth::for_client(http.clone(), saved.client.as_deref());
    if saved.tokens.expires_soon() {
        saved.tokens = retry("refreshing the login", || oauth.refresh(&saved.tokens))
            .await
            .context("run `aerie-server login` again")?;
    }
    let session = retry("opening the game session", || {
        account::new_session_for(
            http,
            &saved.tokens,
            saved.profile.uuid,
            aerie_auth::is_launcher(saved.client.as_deref()),
        )
    })
    .await?;
    saved.session = Some(session.clone());
    saved.save(path).await?;
    Ok(session)
}

impl ServerAccount {
    /// Loads the saved login, if any, and opens a game session with it. A
    /// saved session that still lasts is used at once (a start without the
    /// network works while it does); the session and the login are then
    /// kept fresh in the background, and saved.
    pub async fn start(path: &Path, server_cert_der: &[u8]) -> Result<Option<Arc<Self>>> {
        let Some(mut saved) = Saved::load(path).await? else {
            tracing::warn!(
                "no server login at {}: release clients will refuse this server; \
                 run `aerie-server login --account {}` first",
                path.display(),
                path.display()
            );
            return Ok(None);
        };
        let http = aerie_auth::http();
        let session = match saved.session.clone() {
            Some(s) if s.valid_for(SAVED_SESSION_MIN) => {
                info!("using the saved game session");
                s
            }
            _ => match open_session(&http, path, &mut saved).await {
                Ok(s) => s,
                // No network: the saved session, while it has not ended.
                Err(e) => match saved.session.clone().filter(|s| s.valid_for(0)) {
                    Some(s) => {
                        warn!("{e:#}; using the saved game session meanwhile");
                        s
                    }
                    None => return Err(e),
                },
            },
        };
        info!(
            "logged in as {} ({})",
            saved.profile.username, saved.profile.uuid
        );

        let keys = path.with_extension("keys.json");
        let me = Arc::new(Self {
            verifier: TokenVerifier::with_cache(http.clone(), keys),
            http,
            session: RwLock::new(session),
            audience: uuid::Uuid::new_v4().to_string(),
            cert_fingerprint: aerie_auth::cert_fingerprint(server_cert_der),
        });
        // The keys players' tokens are checked with, ahead of the first
        // join (a join that had to fetch them could time out).
        let weak = Arc::downgrade(&me);
        tokio::spawn(async move {
            if let Some(me) = weak.upgrade() {
                me.verifier.prefetch().await;
            }
        });
        let weak = Arc::downgrade(&me);
        let path = path.to_owned();
        tokio::spawn(async move {
            let mut since_login = Duration::ZERO;
            loop {
                // Sooner when the session ends before the next round.
                let current = match weak.upgrade() {
                    Some(me) => me.session().await,
                    None => return,
                };
                let wait = if current.valid_for(SESSION_REFRESH.as_secs() as i64 + 60) {
                    SESSION_REFRESH
                } else {
                    Duration::from_secs(60)
                };
                tokio::time::sleep(wait).await;
                since_login += wait;
                let Some(me) = weak.upgrade() else { return };
                if since_login >= LOGIN_REFRESH {
                    let oauth = OAuth::for_client(me.http.clone(), saved.client.as_deref());
                    match oauth.refresh(&saved.tokens).await {
                        Ok(t) => {
                            saved.tokens = t;
                            since_login = Duration::ZERO;
                            if let Err(e) = saved.save(&path).await {
                                warn!("saving the login failed: {e}");
                            }
                        }
                        Err(e) => warn!("login refresh failed: {e}"),
                    }
                }
                let current = me.session().await;
                let next = match account::refresh_session(&me.http, &current).await {
                    Ok(s) => Some(s),
                    // An ended session cannot be renewed: a new one.
                    Err(e) => {
                        warn!("game session refresh failed: {e}");
                        if current.valid_for(0) {
                            None
                        } else {
                            open_session(&me.http, &path, &mut saved).await.ok()
                        }
                    }
                };
                if let Some(s) = next {
                    saved.session = Some(s.clone());
                    if let Err(e) = saved.save(&path).await {
                        warn!("saving the login failed: {e}");
                    }
                    *me.session.write().await = s;
                }
            }
        });
        Ok(Some(me))
    }

    pub async fn session(&self) -> GameSession {
        self.session.read().await.clone()
    }
}

/// `aerie-server login`: device-flow login, then picks the game profile and saves it.
pub async fn login_command(path: &Path, profile_name: Option<String>) -> Result<()> {
    let http = aerie_auth::http();
    let oauth = OAuth::server(http.clone());
    let code = oauth.start().await?;
    let link = code
        .verification_uri_complete
        .clone()
        .unwrap_or_else(|| code.verification_uri.clone());
    println!();
    println!(
        "  Open this link on any device (your phone works) and log in to your Hytale account:"
    );
    println!("    {link}");
    println!("  Code: {}", code.user_code);
    println!("  Waiting up to {} minutes...", code.expires_in / 60);
    println!();
    let tokens = oauth.wait(&code).await?;

    let profiles = account::profiles(&http, &tokens).await?;
    let profile = match &profile_name {
        Some(name) => profiles.iter().find(|p| &p.username == name).cloned(),
        None => profiles.first().cloned(),
    };
    let Some(profile) = profile else {
        if profiles.is_empty() {
            bail!("this account has no game profile");
        }
        let names: Vec<_> = profiles.iter().map(|p| p.username.as_str()).collect();
        bail!(
            "no profile named {:?}; this account has {names:?}",
            profile_name.unwrap_or_default()
        );
    };
    Saved {
        tokens,
        profile: profile.clone(),
        client: Some(aerie_auth::oauth::SERVER_CLIENT_ID.to_owned()),
        session: None,
    }
    .save(path)
    .await?;
    println!(
        "  Logged in as {}. Saved to {} (keep this file private: it is a login).",
        profile.username,
        path.display()
    );
    Ok(())
}
