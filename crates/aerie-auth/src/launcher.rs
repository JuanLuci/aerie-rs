//! The launcher's browser login: OAuth 2 authorization code with PKCE
//! (RFC 7636). The account site's consent page sends the browser back to a
//! local port, which it reads from the `state` parameter (base64 of
//! `{"state": "...", "port": "..."}`). Only this login may list and download
//! client builds.

use base64::Engine;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::oauth::{OAuth, Tokens};
use crate::{Error, Result};

/// Where the account site sends the code (it forwards to the local port).
pub const REDIRECT: &str = "https://accounts.hytale.com/consent/client";
const CALLBACK_PATH: &str = "/authorization-callback";

/// A sign-in waiting for the browser.
pub struct Pending {
    /// The page to open.
    pub link: String,
    verifier: String,
    state: String,
    listener: TcpListener,
}

fn random_bytes(n: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(n + 16);
    while out.len() < n {
        out.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    out.truncate(n);
    out
}

/// `n` characters of the base32 alphabet (A–Z, 2–7).
fn random_state(n: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    random_bytes(n)
        .into_iter()
        .map(|b| ALPHABET[(b & 31) as usize] as char)
        .collect()
}

/// The PKCE challenge of `verifier`: base64url(SHA-256), no padding.
pub fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// The `state` the consent page reads: our check value and the local port.
pub fn wrap_state(state: &str, port: u16) -> String {
    let json = serde_json::json!({ "state": state, "port": port.to_string() });
    base64::engine::general_purpose::STANDARD.encode(json.to_string())
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("-"), 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 3;
                        continue;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One query parameter of a request target.
fn param(target: &str, name: &str) -> Option<String> {
    let query = target.split_once('?')?.1;
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (unescape(k) == name).then(|| unescape(v))
    })
}

/// Step 1: listen on a local port and build the sign-in page's link.
pub async fn start(oauth: &OAuth) -> Result<Pending> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(random_bytes(32));
    let state = random_state(26);
    let params = [
        ("access_type", "offline".to_owned()),
        ("client_id", oauth.client_id().to_owned()),
        ("code_challenge", challenge(&verifier)),
        ("code_challenge_method", "S256".to_owned()),
        ("redirect_uri", REDIRECT.to_owned()),
        ("response_type", "code".to_owned()),
        ("scope", oauth.scopes().to_owned()),
        ("state", wrap_state(&state, port)),
    ];
    let query: Vec<String> = params
        .iter()
        .map(|(k, v)| format!("{k}={}", escape(v)))
        .collect();
    let link = format!("{}/auth?{}", oauth.base(), query.join("&"));
    Ok(Pending {
        link,
        verifier,
        state,
        listener,
    })
}

impl Pending {
    /// Step 2: wait for the browser to come back, then trade the code for
    /// tokens. Requests that are not the callback are answered and ignored.
    pub async fn finish(self, oauth: &OAuth) -> Result<Tokens> {
        loop {
            let (mut s, _) = self.listener.accept().await?;
            let mut buf = vec![0u8; 8192];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]);
            let target = head
                .lines()
                .next()
                .and_then(|l| l.split(' ').nth(1))
                .unwrap_or("")
                .to_owned();
            if !target.starts_with(CALLBACK_PATH) {
                let _ = s
                    .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
                continue;
            }
            let (ok, outcome) = match (param(&target, "code"), param(&target, "error")) {
                _ if param(&target, "state").as_deref() != Some(self.state.as_str()) => {
                    (false, Err(Error::LoginRefused("the sign-in answer is not ours".into())))
                }
                (Some(code), _) if !code.is_empty() => (true, Ok(code)),
                (_, Some(e)) => (false, Err(Error::LoginRefused(e))),
                _ => (false, Err(Error::LoginRefused("no code in the sign-in answer".into()))),
            };
            let page = if ok {
                "Signed in. You can close this tab and go back to Aerie."
            } else {
                "Sign-in failed. Go back to Aerie for details."
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                page.len()
            );
            let _ = s.write_all(reply.as_bytes()).await;
            let _ = s.flush().await;
            let code = outcome?;
            return oauth.exchange(&code, &self.verifier, REDIRECT).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_matches_the_rfc_example() {
        // RFC 7636, appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn state_carries_the_port() {
        let s = wrap_state("ABC", 4321);
        let raw = base64::engine::general_purpose::STANDARD.decode(s).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(v["state"], "ABC");
        assert_eq!(v["port"], "4321");
        assert_eq!(random_state(26).len(), 26);
    }

    #[test]
    fn reads_callback_parameters() {
        let t = "/authorization-callback?code=a%2Bb&state=XY";
        assert_eq!(param(t, "code").as_deref(), Some("a+b"));
        assert_eq!(param(t, "state").as_deref(), Some("XY"));
        assert_eq!(param(t, "error"), None);
        assert_eq!(escape("a b/c"), "a%20b%2Fc");
    }
}
