//! Game profiles, the server's game session and the join calls (spec 04).

use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::oauth::Tokens;
use crate::{ACCOUNT_DATA, Error, Result, SESSION_SERVICE, check};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub uuid: Uuid,
    pub username: String,
}

#[derive(Deserialize)]
struct Profiles {
    #[serde(default)]
    profiles: Vec<Profile>,
}

/// Tokens of a server's game session.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameSession {
    pub session_token: String,
    pub identity_token: String,
    pub expires_at: Option<String>,
}

impl std::fmt::Debug for GameSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GameSession")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl GameSession {
    /// When the session ends (unix seconds): the `exp` of its session
    /// token, read without checking the signature (it is our own token).
    pub fn expires_unix(&self) -> Option<i64> {
        use base64::Engine;
        let payload = self.session_token.split('.').nth(1)?;
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload.trim_end_matches('='))
            .ok()?;
        serde_json::from_slice::<serde_json::Value>(&bytes).ok()?["exp"].as_i64()
    }

    /// Whether the session is still good for at least `secs` seconds.
    pub fn valid_for(&self, secs: i64) -> bool {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        self.expires_unix().is_some_and(|exp| exp > now + secs)
    }
}

pub async fn profiles(http: &reqwest::Client, oauth: &Tokens) -> Result<Vec<Profile>> {
    profiles_for(http, oauth, false).await
}

/// The account's game profiles; a launcher login (`launcher`) reads them
/// from the launcher's data, which is the only place it may.
pub async fn profiles_for(
    http: &reqwest::Client,
    oauth: &Tokens,
    launcher: bool,
) -> Result<Vec<Profile>> {
    let url = if launcher {
        format!(
            "{ACCOUNT_DATA}/my-account/get-launcher-data?client_id={}",
            crate::oauth::LAUNCHER_CLIENT_ID
        )
    } else {
        format!("{ACCOUNT_DATA}/my-account/get-profiles")
    };
    let req = http
        .get(url)
        .bearer_auth(&oauth.access_token)
        .header("Accept", "application/json");
    let r = crate::as_launcher(http, req, launcher).await.send().await?;
    Ok(check("profiles", r)
        .await?
        .json::<Profiles>()
        .await?
        .profiles)
}

pub async fn new_session(
    http: &reqwest::Client,
    oauth: &Tokens,
    profile: Uuid,
) -> Result<GameSession> {
    new_session_for(http, oauth, profile, false).await
}

/// `new_session` for a login of the launcher's (`launcher`) or the server's.
pub async fn new_session_for(
    http: &reqwest::Client,
    oauth: &Tokens,
    profile: Uuid,
    launcher: bool,
) -> Result<GameSession> {
    let req = http
        .post(format!("{SESSION_SERVICE}/game-session/new"))
        .bearer_auth(&oauth.access_token)
        .json(&json!({ "uuid": profile }));
    let r = crate::as_launcher(http, req, launcher).await.send().await?;
    Ok(check("game session", r).await?.json().await?)
}

pub async fn refresh_session(http: &reqwest::Client, session: &GameSession) -> Result<GameSession> {
    let r = http
        .post(format!("{SESSION_SERVICE}/game-session/refresh"))
        .bearer_auth(&session.session_token)
        .send()
        .await?;
    Ok(check("game session refresh", r).await?.json().await?)
}

/// `/server-join/auth-grant`: a grant the joining client will exchange.
pub async fn auth_grant(
    http: &reqwest::Client,
    session: &GameSession,
    player_identity_token: &str,
    audience: &str,
) -> Result<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct A {
        authorization_grant: Option<String>,
    }
    let r = http
        .post(format!("{SESSION_SERVICE}/server-join/auth-grant"))
        .bearer_auth(&session.session_token)
        .json(&json!({ "identityToken": player_identity_token, "aud": audience }))
        .send()
        .await?;
    check("auth grant", r)
        .await?
        .json::<A>()
        .await?
        .authorization_grant
        .ok_or(Error::BadToken("empty grant".into()))
}

/// `/server-join/auth-token`: exchanges the grant the client sent for the
/// server's access token, bound to the server certificate.
pub async fn auth_token(
    http: &reqwest::Client,
    session: &GameSession,
    grant: &str,
    server_cert_fingerprint: &str,
) -> Result<String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct A {
        access_token: Option<String>,
    }
    let r = http
        .post(format!("{SESSION_SERVICE}/server-join/auth-token"))
        .bearer_auth(&session.session_token)
        .json(&json!({ "authorizationGrant": grant, "x509Fingerprint": server_cert_fingerprint }))
        .send()
        .await?;
    check("auth token", r)
        .await?
        .json::<A>()
        .await?
        .access_token
        .ok_or(Error::BadToken("empty access token".into()))
}

/// What a server keeps on disk between runs: the OAuth tokens, which profile
/// it uses and its last game session (so that a start without network can
/// still use it while it lasts).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Saved {
    pub tokens: Tokens,
    pub profile: Profile,
    /// The OAuth client the login was made with (`hytale-launcher` for the
    /// browser sign-in, `hytale-server` for a code); a refresh token only
    /// renews with its own client. Absent in older files: the server's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<GameSession>,
}

impl Saved {
    pub async fn load(path: &std::path::Path) -> Result<Option<Self>> {
        match tokio::fs::read(path).await {
            Ok(b) => Ok(Some(serde_json::from_slice(&b)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes the login: to a temporary file first, readable by its owner
    /// only (Unix), then moved over the old one, so that a stop halfway
    /// never leaves half a file.
    pub async fn save(&self, path: &std::path::Path) -> Result<()> {
        let tmp = path.with_extension("tmp");
        tokio::fs::write(&tmp, serde_json::to_vec_pretty(self)?).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).await?;
        }
        tokio::fs::rename(&tmp, path).await?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    fn session_ending(exp: i64) -> GameSession {
        let b = |v: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v);
        GameSession {
            session_token: format!(
                "{}.{}.sig",
                b(r#"{"alg":"EdDSA"}"#),
                b(&format!(r#"{{"exp":{exp}}}"#))
            ),
            identity_token: String::new(),
            expires_at: None,
        }
    }

    fn now() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    }

    #[test]
    fn a_session_knows_when_it_ends() {
        let s = session_ending(now() + 600);
        assert!(s.valid_for(300));
        assert!(!s.valid_for(900));
        assert!(!session_ending(now() - 1).valid_for(0));
        let bad = GameSession {
            session_token: "not a token".into(),
            ..s
        };
        assert!(!bad.valid_for(0));
    }

    #[tokio::test]
    async fn a_login_saved_before_sessions_still_loads_and_keeps_a_session() {
        let dir = std::env::temp_dir().join(format!("aerie-auth-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("account.json");
        let old = r#"{"tokens":{"access_token":"a","refresh_token":"r","expires_at":1},"profile":{"uuid":"11111111-2222-3333-4444-555555555555","username":"x"}}"#;
        std::fs::write(&path, old).unwrap();
        let mut saved = Saved::load(&path).await.unwrap().unwrap();
        assert!(saved.session.is_none());
        saved.session = Some(session_ending(now() + 600));
        saved.save(&path).await.unwrap();
        let back = Saved::load(&path).await.unwrap().unwrap();
        assert!(back.session.unwrap().valid_for(300));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
