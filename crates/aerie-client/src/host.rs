//! Hosting a world on this device: the Aerie server runs inside the app, on
//! its own threads, with the app's account and game files, and the client
//! joins it like any other server. Players on the same network can join it
//! too (release clients with a real login: the server signs in with the
//! app's account).

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use anyhow::Result;

/// The port the hosted server takes (the game's usual one).
pub const PORT: u16 = aerie_protocol::version::DEFAULT_PORT;

/// A server running in the app.
pub struct Host {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    /// Its result when it ends (an error that stopped it at start-up).
    done: mpsc::Receiver<Result<(), String>>,
    pub ended: Option<Result<(), String>>,
}

/// The server's folder inside the app's private folder.
pub fn dir(data: &Path) -> PathBuf {
    data.join("server")
}

/// The command line the hosted server runs with: every file it keeps in
/// its folder, the game files `assets` and the account from the app's.
fn args(data: &Path, assets: &Path) -> Vec<String> {
    let d = dir(data);
    let s = |p: PathBuf| p.to_string_lossy().into_owned();
    vec![
        "--bind".into(),
        format!("0.0.0.0:{PORT}"),
        "--assets".into(),
        s(assets.to_owned()),
        "--account".into(),
        s(crate::setup::account_file(data)),
        "--config".into(),
        s(d.join("config.json")),
        "--permissions".into(),
        s(d.join("permissions.json")),
        "--world".into(),
        s(d.join("world")),
        "--cache-dir".into(),
        s(d.join("cache")),
    ]
}

impl Host {
    /// Starts the server for the app folder `data`, with the game files `assets`.
    pub fn start(data: &Path, assets: &Path) -> Result<Host> {
        std::fs::create_dir_all(dir(data))?;
        let args = args(data, assets);
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let (done_tx, done) = mpsc::channel();
        std::thread::Builder::new()
            .name("server".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_multi_thread()
                    .thread_name("server-rt")
                    .enable_all()
                    .build()
                    .map_err(anyhow::Error::from)
                    .and_then(|rt| {
                        rt.block_on(aerie_server::run(args, async {
                            let _ = stop_rx.await;
                        }))
                    })
                    .map_err(|e| format!("{e:#}"));
                if let Err(e) = &result {
                    log::error!("the hosted server stopped: {e}");
                }
                let _ = done_tx.send(result);
            })?;
        Ok(Host {
            stop: Some(stop_tx),
            done,
            ended: None,
        })
    }

    /// Whether it takes connections now.
    pub fn ready(&self) -> bool {
        aerie_server::listening()
    }

    /// Notes whether it has ended; true once it has (it ends on its own only
    /// when it fails).
    pub fn poll(&mut self) -> bool {
        if self.ended.is_none()
            && let Ok(r) = self.done.try_recv()
        {
            self.ended = Some(r);
        }
        self.ended.is_some()
    }

    /// Asks it to stop: players are told, the world is saved.
    pub fn stop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop();
    }
}
