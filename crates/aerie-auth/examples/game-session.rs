//! A game session for testing the official client under aerie-loader, made
//! the way the Aerie app makes one on the phone: the saved launcher login
//! (renewed with its refresh token when it is about to end) and
//! `game-session/new` for the player.
//!
//! `cargo run -p aerie-auth --example game-session -- LOGIN.json UUID OUT.json`
//!
//! LOGIN.json holds the launcher login (`Tokens`, rewritten when renewed);
//! OUT.json gets `session_token` and `identity_token`. Both are secrets.

use aerie_auth::account;
use aerie_auth::oauth::{OAuth, Tokens};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = std::env::args().collect();
    let [_, login, uuid, out] = &a[..] else {
        return Err("usage: game-session LOGIN.json UUID OUT.json".into());
    };
    let http = aerie_auth::http();
    let mut tokens: Tokens = serde_json::from_slice(&std::fs::read(login)?)?;
    if tokens.expires_soon() {
        tokens = OAuth::launcher(http.clone()).refresh(&tokens).await?;
        std::fs::write(login, serde_json::to_vec(&tokens)?)?;
        eprintln!("login renewed");
    }
    let s = account::new_session_for(&http, &tokens, uuid.parse()?, true).await?;
    let body = serde_json::json!({
        "session_token": s.session_token,
        "identity_token": s.identity_token,
    });
    std::fs::write(out, serde_json::to_vec_pretty(&body)?)?;
    eprintln!("game session until {}", s.expires_at.as_deref().unwrap_or("?"));
    Ok(())
}
