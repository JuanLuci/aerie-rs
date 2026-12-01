//! Aerie dedicated server.
//!
//! ```text
//! aerie-server login [--profile NAME] [--account FILE]
//! aerie-server fetch-game [--out DIR] [--patchline NAME] [--list] [--keep-package] [--account FILE]
//! aerie-server [--bind 0.0.0.0:5520] [--password PW] [--name NAME] [--account FILE]
//!              [--config FILE] [--motd TEXT] [--max-players N] [--max-view-radius N]
//!              [--game-mode adventure|creative]
//! aerie-server probe --upstream ADDR [--capture DIR] [--name NAME] [--script FILE] [--steps "step;step"]
//!              [--chat "line;/command"] (docs/probe.md has every option)
//! aerie-server [...] --replay-setup DIR --captured-registries all|40-60,66|!66
//! aerie-server check [--assets ZIP] [--replay-setup DIR]   (registries the client would refuse)
//! aerie-server proxy --bind 0.0.0.0:5520 --upstream 127.0.0.1:5521 [--capture DIR]
//! ```

use anyhow::Result;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    aerie_server::run(args, aerie_server::stop_signal()).await
}
