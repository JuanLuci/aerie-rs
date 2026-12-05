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

/// The login the server signs in with: its own when the app keeps one
/// (`setup::server_account_file`), else the app's.
fn account(data: &Path) -> PathBuf {
    let own = crate::setup::server_account_file(data);
    if own.is_file() {
        own
    } else {
        crate::setup::account_file(data)
    }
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
        s(account(data)),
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

/// The folder in the APK that holds a start-up cache made when the app was
/// built (`build-apk.py` with `AERIE_APK_CACHE`).
const APK_CACHE: &str = "assets/cache/";

/// Puts the start-up cache shipped in the APK into `cache` (files it does
/// not have yet), so the first world hosted on the phone does not build the
/// registries from the game files (minutes on a phone). The server takes a
/// shipped file only when its key matches: the same game files (by content)
/// and the same registry code; otherwise it builds them as before.
fn seed_cache(cache: &Path) {
    let Some(apk) = own_apk() else { return };
    match seed_cache_from(&apk, cache) {
        Ok(0) => {}
        Ok(n) => log::info!("start-up cache: {n} files from the app"),
        Err(e) => log::warn!("start-up cache from the app: {e:#}"),
    }
}

/// The cache files in `apk` that `cache` lacks, copied in; how many.
fn seed_cache_from(apk: &Path, cache: &Path) -> Result<usize> {
    {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(apk)?)?;
        let mut n = 0;
        for i in 0..zip.len() {
            let mut f = zip.by_index(i)?;
            let Some(name) = f.name().strip_prefix(APK_CACHE).map(str::to_owned) else {
                continue;
            };
            // Only plain names (`kind-hash`), never a path out of the folder.
            if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
                continue;
            }
            let to = cache.join(&name);
            if to.exists() {
                continue;
            }
            std::fs::create_dir_all(cache)?;
            let tmp = cache.join(format!("{name}.tmp"));
            std::io::copy(&mut f, &mut std::fs::File::create(&tmp)?)?;
            std::fs::rename(&tmp, &to)?;
            n += 1;
        }
        Ok(n)
    }
}

/// The installed APK, found from where this library was loaded: with the
/// libraries extracted it is `<app>/lib/<abi>/libaerie_client.so` beside
/// `<app>/base.apk`; loaded straight from the APK it is `<app>/base.apk!/lib/…`.
#[cfg(target_os = "android")]
fn own_apk() -> Option<PathBuf> {
    let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
    let lib = maps
        .lines()
        .filter_map(|l| l.split_whitespace().nth(5))
        .find(|p| p.ends_with("/libaerie_client.so") || p.contains(".apk!/"))?;
    if let Some((apk, _)) = lib.split_once("!/") {
        return Some(PathBuf::from(apk));
    }
    let apk = Path::new(lib).parent()?.parent()?.parent()?.join("base.apk");
    apk.is_file().then_some(apk)
}

#[cfg(not(target_os = "android"))]
fn own_apk() -> Option<PathBuf> {
    None
}

impl Host {
    /// Starts the server for the app folder `data`, with the game files `assets`.
    pub fn start(data: &Path, assets: &Path) -> Result<Host> {
        std::fs::create_dir_all(dir(data))?;
        let args = args(data, assets);
        let cache = dir(data).join("cache");
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let (done_tx, done) = mpsc::channel();
        std::thread::Builder::new()
            .name("server".into())
            .spawn(move || {
                seed_cache(&cache);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn shipped_cache_is_copied_once_and_stays_in_its_folder() {
        let root = std::env::temp_dir().join(format!("aerie-seed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let apk = root.join("base.apk");
        let mut w = zip::ZipWriter::new(std::fs::File::create(&apk).unwrap());
        let o = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, body) in [
            ("classes.dex", "dex"),
            ("assets/cache/registries-abc", "regs"),
            ("assets/cache/assets-def", "list"),
            ("assets/cache/../evil", "no"),
            ("assets/cache/.hidden", "no"),
        ] {
            w.start_file(name, o).unwrap();
            w.write_all(body.as_bytes()).unwrap();
        }
        w.finish().unwrap();
        let cache = root.join("server").join("cache");
        assert_eq!(seed_cache_from(&apk, &cache).unwrap(), 2);
        assert_eq!(std::fs::read_to_string(cache.join("registries-abc")).unwrap(), "regs");
        assert_eq!(std::fs::read_to_string(cache.join("assets-def")).unwrap(), "list");
        assert!(!root.join("server").join("evil").exists());
        assert!(!cache.join(".hidden").exists());
        // A file already there is kept (a cache the phone built itself).
        std::fs::write(cache.join("registries-abc"), "own").unwrap();
        assert_eq!(seed_cache_from(&apk, &cache).unwrap(), 0);
        assert_eq!(std::fs::read_to_string(cache.join("registries-abc")).unwrap(), "own");
        let _ = std::fs::remove_dir_all(&root);
    }
}
