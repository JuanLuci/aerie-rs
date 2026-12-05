//! The official Hytale client on this device: its macOS (Apple Silicon)
//! build, downloaded with the player's own login and run by aerie-loader
//! in the app's game activity (`GameActivity`, its own process).
//!
//! The worker here gets it ready and reports like the setup (`Setup`):
//! the build is downloaded once (the app bundle is kept, not the server or
//! the node editor; `Assets.zip` is the one the app already has), a game
//! session is made for
//! the player, and the arguments of the start are written to a private
//! file the game activity reads (and deletes) when it starts.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use aerie_auth::account::{self, Saved};
use aerie_auth::game;
use aerie_auth::oauth::{OAuth, SERVER_CLIENT_ID};
use anyhow::{Context, Result, anyhow, bail};

use crate::setup::{self, Setup, scrub};

/// The platform names of the macOS Apple Silicon build.
const OS: &str = "darwin";
const ARCH: &str = "arm64";
/// Written last into the install, with the build number.
const DONE: &str = ".complete";

/// Where the build is kept.
pub fn install_dir(data: &Path) -> PathBuf {
    data.join("Official")
}

/// The client's program in the install.
pub fn executable(data: &Path) -> PathBuf {
    install_dir(data).join("Client/Hytale.app/Contents/MacOS/HytaleClient")
}

/// The file with the arguments of the next start (one a line).
pub fn args_file(data: &Path) -> PathBuf {
    data.join("official.args")
}

/// The client's own log of the last start (the loader's and the client's
/// output).
pub fn log_file(data: &Path) -> PathBuf {
    data.join("official.log")
}

pub fn installed(data: &Path) -> bool {
    install_dir(data).join(DONE).is_file() && executable(data).is_file()
}

/// Whether a file of the build is kept, and where (`None`: skipped).
fn place(path: &str, out: &Path) -> Option<PathBuf> {
    // Every bundled library stays: the loader answers a library with the
    // app's Android build when it has one, and maps the macOS copy (QUIC,
    // zstd, ...) when it has none.
    let keep = path.starts_with("Client/Hytale.app/Contents/")
        && !path.contains("/NodeEditor/")
        && !path.contains("/_CodeSignature/");
    if !keep {
        return None;
    }
    let mut dest = out.to_path_buf();
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
            return None;
        }
        dest.push(part);
    }
    Some(dest)
}

/// Starts the worker: `Setup::Ready` once the arguments are written.
pub fn start(data: PathBuf, assets: PathBuf) -> mpsc::Receiver<Setup> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(anyhow::Error::from)
            .and_then(|rt| rt.block_on(run(&data, &assets, &tx)));
        let last = match result {
            Ok(()) => Setup::Ready,
            Err(e) => {
                let why = scrub(&format!("{e:#}"));
                log::warn!("official client: {why}");
                Setup::Failed(why)
            }
        };
        let _ = tx.send(last);
    });
    rx
}

async fn run(data: &Path, assets: &Path, tx: &mpsc::Sender<Setup>) -> Result<()> {
    let say = |s: Setup| {
        let _ = tx.send(s);
    };
    let http = aerie_auth::http();
    let path = setup::account_file(data);
    let mut saved = Saved::load(&path)
        .await?
        .ok_or_else(|| anyhow!("sign in first"))?;
    let launcher = aerie_auth::is_launcher(saved.client.as_deref());
    if saved.tokens.expires_soon() {
        say(Setup::Status("Renewing the sign-in...".into()));
        let oauth = if launcher {
            OAuth::launcher(http.clone())
        } else {
            OAuth::server(http.clone())
        };
        saved.tokens = oauth.refresh(&saved.tokens).await?;
        saved.save(&path).await?;
    }
    if !installed(data) {
        fetch(&http, &saved, data, tx).await.map_err(|e| {
            if launcher {
                e
            } else {
                e.context("the official client is listed only to the browser sign-in; sign out and sign in with the browser")
            }
        })?;
    }
    if !assets.is_file() {
        bail!("no Assets.zip at {}", assets.display());
    }
    if launcher && !setup::server_account_file(data).is_file() {
        server_login(&http, data, &saved, tx).await?;
    }
    say(Setup::Status("Starting a game session...".into()));
    let session =
        account::new_session_for(&http, &saved.tokens, saved.profile.uuid, launcher).await?;
    write_args(data, assets, &saved, &session)?;
    Ok(())
}

/// The hosted world's own login (the code sign-in): official clients
/// refuse a world whose server cannot sign them in, and the browser's
/// login makes client sessions only.
async fn server_login(
    http: &reqwest::Client,
    data: &Path,
    saved: &Saved,
    tx: &mpsc::Sender<Setup>,
) -> Result<()> {
    let oauth = OAuth::server(http.clone());
    let code = oauth.start().await?;
    let _ = tx.send(Setup::Code {
        code: code.user_code.clone(),
        link: code.verification_uri.clone(),
        open_link: code
            .verification_uri_complete
            .clone()
            .unwrap_or_else(|| code.verification_uri.clone()),
        minutes: code.expires_in / 60,
        browser: None,
    });
    let tokens = oauth.wait(&code).await?;
    let profiles = account::profiles(http, &tokens).await?;
    let profile = profiles
        .iter()
        .find(|p| p.uuid == saved.profile.uuid)
        .or(profiles.first())
        .cloned()
        .ok_or(aerie_auth::Error::NoProfile)?;
    let _ = tx.send(Setup::SignedIn(profile.username.clone()));
    let server = Saved {
        tokens,
        profile,
        client: Some(SERVER_CLIENT_ID.to_owned()),
        session: None,
    };
    setup::save_private(&server, &setup::server_account_file(data)).await?;
    log::info!("official client: the hosted world has its own login now");
    Ok(())
}

/// Downloads the macOS build's fresh-install patch and keeps what the
/// loader runs (see `place`).
async fn fetch(
    http: &reqwest::Client,
    saved: &Saved,
    data: &Path,
    tx: &mpsc::Sender<Setup>,
) -> Result<()> {
    let _ = tx.send(Setup::Status("Looking for the official client...".into()));
    let version = game::launcher_version(http).await;
    let (status, body) = game::launcher_patches(
        http,
        &saved.tokens,
        OS,
        ARCH,
        game::DEFAULT_PATCHLINE,
        version.as_deref(),
    )
    .await?;
    if !(200..300).contains(&status) {
        let short: String = body.chars().take(300).collect();
        bail!("the patch list answered {status}: {short}");
    }
    let listed: serde_json::Value = serde_json::from_str(&body)?;
    let (build, url) =
        game::fresh_install(&listed).ok_or_else(|| anyhow!("no macOS build in the patch list"))?;
    log::info!("official client: macOS build {build}");
    let patch = data.join(format!("macos-{build}.pwr"));
    if !patch.exists() {
        let dl = game::download_client();
        let mut sent = Instant::now() - Duration::from_secs(1);
        let mut progress = |done: u64, total: Option<u64>| {
            if sent.elapsed() >= Duration::from_millis(200) || Some(done) == total {
                sent = Instant::now();
                let _ = tx.send(Setup::Progress { done, total });
            }
        };
        let mut lost = || {
            let _ = tx.send(Setup::Retrying);
        };
        game::download_with(
            &dl,
            || std::future::ready(Ok(url.clone())),
            None,
            &patch,
            &mut progress,
            &mut lost,
            game::Patience::default(),
        )
        .await?;
    }
    let _ = tx.send(Setup::Unpacking);
    let data = data.to_path_buf();
    tokio::task::spawn_blocking(move || unpack(&patch, &data, build)).await?
}

fn unpack(patch: &Path, data: &Path, build: u64) -> Result<()> {
    let fresh = data.join("Official.new");
    let _ = std::fs::remove_dir_all(&fresh);
    let mut kept = 0usize;
    aerie_auth::pwr::unpack(
        patch,
        |e| {
            let dest = place(&e.path, &fresh)?;
            kept += 1;
            Some(dest)
        },
        |_, _| {},
    )
    .with_context(|| format!("unpacking {}", patch.display()))?;
    if !fresh
        .join("Client/Hytale.app/Contents/MacOS/HytaleClient")
        .is_file()
    {
        let _ = std::fs::remove_dir_all(&fresh);
        bail!("the macOS build has no HytaleClient");
    }
    // The interface data next to the program too, where the loader's
    // tested layout has it (the bundle keeps it in Resources).
    let contents = fresh.join("Client/Hytale.app/Contents");
    #[cfg(unix)]
    if contents.join("Resources/Data").is_dir() && !contents.join("MacOS/Data").exists() {
        std::os::unix::fs::symlink("../Resources/Data", contents.join("MacOS/Data"))?;
    }
    std::fs::write(fresh.join(DONE), build.to_string())?;
    let old = install_dir(data);
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(&fresh, &old)?;
    log::info!("official client: kept {kept} files of build {build}");
    std::fs::remove_file(patch)?;
    Ok(())
}

/// The arguments of the start, for `aerie-play`'s `SDL_main`: the
/// process's environment, the log, then the client's program and its own
/// arguments. Private (the session's tokens are in it); the game activity
/// deletes it once read.
fn write_args(
    data: &Path,
    assets: &Path,
    saved: &Saved,
    session: &account::GameSession,
) -> Result<()> {
    let home = data.join("OfficialHome");
    let user = data.join("OfficialUserData");
    let tmp = data.join("OfficialTmp");
    for d in [&home, &user, &tmp] {
        std::fs::create_dir_all(d)?;
    }
    let s = |p: &Path| p.display().to_string();
    let lines = [
        format!("--env=HOME={}", s(&home)),
        format!("--env=TMPDIR={}", s(&tmp)),
        format!("--log={}", s(&log_file(data))),
        s(&executable(data)),
        "--app-dir".into(),
        s(&install_dir(data)),
        "--user-dir".into(),
        s(&user),
        "--assets-path".into(),
        s(assets),
        "--auth-mode".into(),
        "authenticated".into(),
        "--identity-token".into(),
        session.identity_token.clone(),
        "--session-token".into(),
        session.session_token.clone(),
        "--uuid".into(),
        saved.profile.uuid.to_string(),
        "--name".into(),
        saved.profile.username.clone(),
        // Straight into the world hosted on this device.
        "--server".into(),
        format!("127.0.0.1:{}", crate::host::PORT),
    ];
    let file = args_file(data);
    // A fresh log for each start.
    let _ = std::fs::remove_file(log_file(data));
    std::fs::write(&file, lines.join("\n"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_app_bundle_only() {
        let out = Path::new("/x");
        let m = "Client/Hytale.app/Contents/MacOS/";
        assert!(place(&format!("{m}HytaleClient"), out).is_some());
        assert!(place(&format!("{m}Noesis.dylib"), out).is_some());
        assert!(place("Client/Hytale.app/Contents/Resources/Data/Game/a.json", out).is_some());
        assert!(place(&format!("{m}libquiche.dylib"), out).is_some());
        assert!(place(&format!("{m}NodeEditor/Noesis.dylib"), out).is_none());
        assert!(place("Server/HytaleServer.jar", out).is_none());
        assert!(place("Assets.zip", out).is_none());
        assert!(place(&format!("{m}../../x"), out).is_none());
    }
}
