//! Getting ready to play: sign in with the game account, download the game
//! and keep the files the client needs: `Assets.zip`, and the official
//! client build's interface data (its `Data` folder: interface documents,
//! fonts, translations), which the client reads at run time and never
//! ships. It runs on its own thread and reports through a channel; nothing
//! here is drawn.
//! The login and the download are `aerie-auth`'s (the same as
//! `aerie-server fetch-game`); only the steps around them are new.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use aerie_auth::account::{self, Saved};
use aerie_auth::game::{self, DEFAULT_PATCHLINE};
use aerie_auth::launcher;
use aerie_auth::oauth::{LAUNCHER_CLIENT_ID, OAuth, SERVER_CLIENT_ID, Tokens};
use anyhow::{Context, Result, anyhow, bail};

/// What the worker tells the screen.
#[derive(Debug)]
pub enum Setup {
    /// A line for the status area.
    Status(String),
    /// The person must sign in: in the browser at `browser` (the page
    /// comes back to the app on its own), or on any device by opening
    /// `link` and typing `code`.
    Code {
        code: String,
        /// The page to show, short enough to type.
        link: String,
        /// The page with the code already filled in, for the button that opens it.
        open_link: String,
        minutes: u64,
        /// The browser sign-in page (the launcher's login), when this
        /// device can take the browser's answer.
        browser: Option<String>,
    },
    /// The connection is lost (the phone's network goes away while the app is
    /// in the background); the worker waits and tries again. Any other
    /// message means it is back.
    Retrying,
    SignedIn(String),
    Progress {
        done: u64,
        total: Option<u64>,
    },
    Unpacking,
    /// `Assets.zip` is in place.
    Ready,
    Failed(String),
}

/// Takes the links out of an error text: a signed download link must not
/// end up on the screen or in the log.
pub(crate) fn scrub(text: &str) -> String {
    text.split(' ')
        .map(|w| {
            let bare = w.trim_matches(['(', ')', ':', ',', '"']);
            if bare.starts_with("http://") || bare.starts_with("https://") {
                w.replace(bare, "<link>")
            } else {
                w.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// How long a step that needs the network keeps trying before it gives up.
const GIVE_UP: Duration = Duration::from_secs(15 * 60);
const RETRY_EVERY: Duration = Duration::from_secs(3);
/// How many times an expired sign-in code is replaced by a new one.
const CODES: u32 = 4;

/// Runs a request again after a lost connection or a server error, telling
/// the screen, until it works, is refused for good, or `GIVE_UP` has passed.
async fn patient<T, F, Fut>(tx: &mpsc::Sender<Setup>, mut f: F) -> aerie_auth::Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = aerie_auth::Result<T>>,
{
    let began = Instant::now();
    loop {
        match f().await {
            Err(e) if e.is_transient() && began.elapsed() < GIVE_UP => {
                log::info!(
                    "connection problem ({}); trying again",
                    scrub(&e.to_string())
                );
                let _ = tx.send(Setup::Retrying);
                tokio::time::sleep(RETRY_EVERY).await;
            }
            r => return r,
        }
    }
}

/// The account file, in the app's private folder.
pub fn account_file(dir: &Path) -> PathBuf {
    dir.join("account.json")
}

pub fn assets_file(dir: &Path) -> PathBuf {
    dir.join("Assets.zip")
}

/// The interface data kept from the client build: its `Data/Game` and
/// `Data/Shared` folders, as `Game` and `Shared`.
pub fn client_data_dir(dir: &Path) -> PathBuf {
    dir.join("ClientData")
}

/// Written last into `client_data_dir`, with the build number.
const CLIENT_DONE: &str = ".complete";

/// The official interface data to use, if there is one: the `Data` folder
/// of an installed official client named by `AERIE_CLIENT_DATA` (a
/// desktop), or the complete copy the setup kept.
pub fn client_data(dir: &Path) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("AERIE_CLIENT_DATA").map(PathBuf::from) {
        if p.join("Game").is_dir() {
            return Some(p);
        }
        log::warn!("AERIE_CLIENT_DATA={} has no Game folder", p.display());
    }
    let kept = client_data_dir(dir);
    kept.join(CLIENT_DONE).is_file().then_some(kept)
}

/// Where a file of the client build is kept under `out`, if it is: the
/// files under a `Data/Game/` or `Data/Shared/` folder, wherever that
/// folder sits in the build (the platforms lay the build out differently).
pub fn client_place(path: &str, out: &Path) -> Option<PathBuf> {
    let at = if path.starts_with("Data/") {
        0
    } else {
        path.find("/Data/")? + 1
    };
    let rest = &path[at + "Data/".len()..];
    if !(rest.starts_with("Game/") || rest.starts_with("Shared/")) {
        return None;
    }
    let mut dest = out.to_path_buf();
    for part in rest.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
            return None;
        }
        dest.push(part);
    }
    Some(dest)
}

/// Starts the worker for the app folder `dir`.
pub fn start(dir: PathBuf) -> mpsc::Receiver<Setup> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(anyhow::Error::from)
            .and_then(|rt| rt.block_on(run(&dir, &tx)));
        let last = match result {
            Ok(_) => Setup::Ready,
            Err(e) => {
                let why = scrub(&format!("{e:#}"));
                log::warn!("setup failed: {why}");
                Setup::Failed(why)
            }
        };
        let _ = tx.send(last);
    });
    rx
}

async fn run(dir: &Path, tx: &mpsc::Sender<Setup>) -> Result<PathBuf> {
    let say = |s: Setup| {
        let _ = tx.send(s);
    };
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let http = aerie_auth::http();
    let saved = signed_in(&http, dir, tx).await?;
    say(Setup::SignedIn(saved.profile.username.clone()));
    let tokens = &saved.tokens;
    // A launcher login gets the game as the launcher does, from the client
    // build (which holds `Assets.zip`); the server's channel list and
    // package are not open to it.
    let launcher = aerie_auth::is_launcher(saved.client.as_deref());

    say(Setup::Status("Looking for the game version...".into()));
    let name = if launcher {
        DEFAULT_PATCHLINE.to_owned()
    } else {
        let lines = patient(tx, || game::patchlines(&http, tokens)).await?;
        lines
            .iter()
            .find(|l| l.name == DEFAULT_PATCHLINE)
            .or(lines.first())
            .map(|l| l.name.clone())
            .ok_or_else(|| anyhow!("this account cannot download the game (no release channel)"))?
    };

    if client_data(dir).is_none() || (launcher && !usable(&assets_file(dir))) {
        let want_assets = !usable(&assets_file(dir));
        match fetch_client(&http, tokens, &name, dir, tx, want_assets, launcher).await {
            Ok(()) => {}
            Err(e) => {
                log::warn!(
                    "no official interface data ({}); the client uses its own screens",
                    scrub(&format!("{e:#}"))
                );
                say(Setup::Status(
                    "The official interface could not be downloaded; using Aerie's own screens."
                        .into(),
                ));
            }
        }
    }
    if usable(&assets_file(dir)) {
        return Ok(assets_file(dir));
    }
    let manifest = patient(tx, || game::manifest(&http, tokens, &name))
        .await
        .map_err(|e| {
            if launcher {
                anyhow!("{e}; the game files could not be downloaded with this sign-in, try signing in with the code")
            } else {
                e.into()
            }
        })?;
    log::info!("game version {} on channel {name}", manifest.version);

    let package = dir.join(format!("package-{}.zip", manifest.version));
    if !package.exists() {
        let dl = game::download_client();
        let mut sent = Instant::now() - Duration::from_secs(1);
        let mut progress = |done: u64, total: Option<u64>| {
            // The screen needs a few updates a second, not one per chunk.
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
            || game::signed_url(&dl, tokens, &manifest.download_url),
            manifest.sha256.as_deref(),
            &package,
            &mut progress,
            &mut lost,
            game::Patience::default(),
        )
        .await?;
    }
    say(Setup::Unpacking);
    let (zip, out) = (package.clone(), assets_file(dir));
    tokio::task::spawn_blocking(move || extract_assets(&zip, &out)).await??;
    std::fs::remove_file(&package)?;
    Ok(assets_file(dir))
}

fn usable(assets: &Path) -> bool {
    assets.is_file() && aerie_assets::pack::Pack::open(assets).is_ok()
}

/// Downloads the client build's fresh-install patch of `channel` and keeps
/// its interface data in `client_data_dir`, and its `Assets.zip` too when
/// `want_assets` (then the game package is not needed at all). The patch
/// file is resumed after a cut and deleted once unpacked.
async fn fetch_client(
    http: &reqwest::Client,
    tokens: &aerie_auth::oauth::Tokens,
    channel: &str,
    dir: &Path,
    tx: &mpsc::Sender<Setup>,
    want_assets: bool,
    launcher: bool,
) -> Result<()> {
    let _ = tx.send(Setup::Status("Looking for the game's interface...".into()));
    let (build, url) =
        patient(tx, || game::client_patch_for(http, tokens, channel, launcher)).await?;
    log::info!("client build {build} on channel {channel}");
    let patch = dir.join(format!("client-{build}.pwr"));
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
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || unpack_client(&patch, &dir, build, want_assets)).await?
}

/// Unpacks the client build patch: interface data into a new folder that
/// replaces `client_data_dir` once complete, and `Assets.zip` if wanted.
pub fn unpack_client(patch: &Path, dir: &Path, build: u64, want_assets: bool) -> Result<()> {
    let fresh = dir.join("ClientData.new");
    let _ = std::fs::remove_dir_all(&fresh);
    let assets_new = dir.join("Assets.zip.client");
    let mut kept = 0usize;
    let mut assets_seen = false;
    aerie_auth::pwr::unpack(
        patch,
        |e| {
            if want_assets
                && !assets_seen
                && (e.path == "Assets.zip" || e.path.ends_with("/Assets.zip"))
            {
                assets_seen = true;
                return Some(assets_new.clone());
            }
            let dest = client_place(&e.path, &fresh)?;
            kept += 1;
            Some(dest)
        },
        |_, _| {},
    )
    .with_context(|| format!("unpacking {}", patch.display()))?;
    if kept == 0 || !fresh.join("Game").is_dir() {
        let _ = std::fs::remove_dir_all(&fresh);
        bail!("the client build has no Data/Game folder");
    }
    std::fs::write(fresh.join(CLIENT_DONE), build.to_string())?;
    let old = client_data_dir(dir);
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(&fresh, &old)?;
    log::info!("kept {kept} interface files of client build {build}");
    if assets_seen {
        if usable(&assets_new) {
            std::fs::rename(&assets_new, assets_file(dir))?;
        } else {
            log::warn!("the Assets.zip in the client build is not usable");
            let _ = std::fs::remove_file(&assets_new);
        }
    }
    std::fs::remove_file(patch)?;
    Ok(())
}

/// For an install made before the setup kept the interface data: fetches it
/// in the background with the saved sign-in (it never asks for a new one).
/// Reports like `start`; `Ready` once kept, `Failed` when it cannot.
pub fn start_client_data(dir: PathBuf) -> mpsc::Receiver<Setup> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(anyhow::Error::from)
            .and_then(|rt| {
                rt.block_on(async {
                    let http = aerie_auth::http();
                    let mut saved = Saved::load(&account_file(&dir))
                        .await?
                        .ok_or_else(|| anyhow!("not signed in"))?;
                    if saved.tokens.expires_soon() {
                        saved.tokens = OAuth::for_client(http.clone(), saved.client.as_deref())
                            .refresh(&saved.tokens)
                            .await?;
                        save_private(&saved, &account_file(&dir)).await?;
                    }
                    let launcher = aerie_auth::is_launcher(saved.client.as_deref());
                    let name = if launcher {
                        DEFAULT_PATCHLINE.to_owned()
                    } else {
                        let lines = game::patchlines(&http, &saved.tokens).await?;
                        lines
                            .iter()
                            .find(|l| l.name == DEFAULT_PATCHLINE)
                            .or(lines.first())
                            .map(|l| l.name.clone())
                            .ok_or_else(|| anyhow!("no release channel"))?
                    };
                    fetch_client(&http, &saved.tokens, &name, &dir, &tx, false, launcher).await
                })
            });
        let last = match result {
            Ok(()) => Setup::Ready,
            Err(e) => {
                let why = scrub(&format!("{e:#}"));
                log::warn!("no official interface data: {why}");
                Setup::Failed(why)
            }
        };
        let _ = tx.send(last);
    });
    rx
}

/// The saved login, renewed; or a new one, with the code shown to the person.
async fn signed_in(http: &reqwest::Client, dir: &Path, tx: &mpsc::Sender<Setup>) -> Result<Saved> {
    let path = account_file(dir);
    let oauth = OAuth::server(http.clone());
    if let Some(mut saved) = Saved::load(&path).await.ok().flatten() {
        if !saved.tokens.expires_soon() {
            return Ok(saved);
        }
        let _ = tx.send(Setup::Status("Renewing the sign-in...".into()));
        match patient(tx, || oauth.refresh(&saved.tokens)).await {
            Ok(t) => {
                saved.tokens = t;
                save_private(&saved, &path).await?;
                return Ok(saved);
            }
            // Refused (revoked, or too old): sign in again. A network
            // failure is not that, and stops here.
            Err(aerie_auth::Error::LoginRefused(_) | aerie_auth::Error::Status { .. }) => {
                log::info!("the saved sign-in no longer works; asking for a new one");
            }
            Err(e) => return Err(e.into()),
        }
    }
    // Two ways at once; the first to finish is the login. The browser
    // sign-in (the launcher's, as the official launcher does it): the page
    // comes back to a local port and the app goes on at once. And a code to
    // type on any device, for a browser that cannot reach this one (another
    // device, a check the phone's browser does not pass); it is polled
    // every few seconds, so it is the slower one.
    let launcher_oauth = OAuth::launcher(http.clone());
    let browser = match launcher::start(&launcher_oauth).await {
        Ok(p) => Some(p),
        Err(e) => {
            log::warn!("no browser sign-in ({e}); a code only");
            None
        }
    };
    let browser_link = browser.as_ref().map(|p| p.link.clone());
    let by_browser = async {
        let Some(p) = &browser else {
            return std::future::pending().await;
        };
        let code = p.code().await?;
        let _ = tx.send(Setup::Status("Finishing the sign-in...".into()));
        patient(tx, || p.exchange(&launcher_oauth, &code)).await
    };
    // A code the person did not use in time is replaced by a new one (the
    // app may have been in the background for all of it).
    let by_code = async {
        let mut round = 0;
        loop {
            round += 1;
            let code = patient(tx, || oauth.start()).await?;
            let _ = tx.send(Setup::Code {
                code: code.user_code.clone(),
                link: code.verification_uri.clone(),
                open_link: code
                    .verification_uri_complete
                    .clone()
                    .unwrap_or_else(|| code.verification_uri.clone()),
                minutes: code.expires_in / 60,
                browser: browser_link.clone(),
            });
            match oauth.wait(&code).await {
                Err(aerie_auth::Error::LoginExpired) if round < CODES => continue,
                r => break r,
            }
        }
    };
    let (tokens, client) = first_login(by_browser, by_code).await?;
    log::info!("signed in ({client})");
    let launcher = client == LAUNCHER_CLIENT_ID;
    let profile = patient(tx, || account::profiles_for(http, &tokens, launcher))
        .await?
        .into_iter()
        .next()
        .ok_or(aerie_auth::Error::NoProfile)?;
    let saved = Saved {
        tokens,
        profile,
        client: Some(client.to_owned()),
        session: None,
    };
    save_private(&saved, &path).await?;
    Ok(saved)
}

/// The first of the two sign-ins to finish, with its OAuth client. A
/// browser sign-in that fails (refused on the page, an answer that is not
/// ours) leaves the code to finish; the code's failure ends the wait.
async fn first_login(
    by_browser: impl std::future::Future<Output = aerie_auth::Result<Tokens>>,
    by_code: impl std::future::Future<Output = aerie_auth::Result<Tokens>>,
) -> aerie_auth::Result<(Tokens, &'static str)> {
    tokio::pin!(by_browser, by_code);
    let mut browser_done = false;
    loop {
        tokio::select! {
            r = &mut by_browser, if !browser_done => match r {
                Ok(t) => return Ok((t, LAUNCHER_CLIENT_ID)),
                Err(e) => {
                    log::warn!("the browser sign-in failed ({}); the code still works", scrub(&e.to_string()));
                    browser_done = true;
                }
            },
            r = &mut by_code => return r.map(|t| (t, SERVER_CLIENT_ID)),
        }
    }
}

/// Saves the login where only this app can read it (the app's own folder on
/// Android; on a desktop the file is also made owner-only).
async fn save_private(saved: &Saved, path: &Path) -> Result<()> {
    saved.save(path).await?;
    if let Some(dir) = path.parent() {
        crate::diag::hide_account(dir);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Takes `Assets.zip` out of the game package (wherever it sits in it) and
/// writes it to `out`, through a `.part` file so a half-written file is never taken for the real one.
pub fn extract_assets(package: &Path, out: &Path) -> Result<()> {
    let mut zip = zip::ZipArchive::new(File::open(package)?)
        .with_context(|| format!("{} is not a zip file", package.display()))?;
    let index = (0..zip.len())
        .find(|&i| {
            zip.name_for_index(i)
                .is_some_and(|n| n == "Assets.zip" || n.ends_with("/Assets.zip"))
        })
        .ok_or_else(|| anyhow!("Assets.zip is not in the game package"))?;
    let mut entry = zip.by_index(index)?;
    let want = entry.size();
    let part = out.with_extension("part");
    let mut file = File::create(&part)?;
    let n = io::copy(&mut entry, &mut file)?;
    if n != want {
        bail!("Assets.zip came out with {n} of {want} bytes");
    }
    file.sync_all()?;
    drop(file);
    // The file must be a zip the client can open.
    aerie_assets::pack::Pack::open(&part).context("the Assets.zip in the package is not usable")?;
    std::fs::rename(&part, out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aerie-client-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (n, b) in files {
            w.start_file(*n, o).unwrap();
            w.write_all(b).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn errors_show_no_links() {
        assert_eq!(
            scrub("http: error sending request for url (https://a.example/x?sig=1): refused"),
            "http: error sending request for url (<link>): refused"
        );
    }

    #[test]
    fn takes_assets_out_of_the_package_and_leaves_the_rest() {
        let dir = temp("extract");
        let inner = zip_of(&[("Common/x.txt", b"hello")]);
        let package = dir.join("package.zip");
        std::fs::write(
            &package,
            zip_of(&[("Server/server.jar", b"not wanted"), ("Assets.zip", &inner)]),
        )
        .unwrap();
        let out = assets_file(&dir);
        extract_assets(&package, &out).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), inner);
        assert!(!out.with_extension("part").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_package_without_assets_or_with_a_broken_one_is_an_error() {
        let dir = temp("extract-bad");
        let package = dir.join("package.zip");
        std::fs::write(&package, zip_of(&[("Server/server.jar", b"x")])).unwrap();
        assert!(extract_assets(&package, &assets_file(&dir)).is_err());
        std::fs::write(&package, zip_of(&[("Assets.zip", b"not a zip")])).unwrap();
        assert!(extract_assets(&package, &assets_file(&dir)).is_err());
        assert!(!assets_file(&dir).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keeps_only_the_interface_data() {
        let out = Path::new("/x");
        let at = |p: &str| client_place(p, out);
        assert_eq!(
            at("Client/Data/Game/Interface/Hud.ui"),
            Some(out.join("Game/Interface/Hud.ui"))
        );
        assert_eq!(
            at("Client/Hytale.app/Contents/Resources/Data/Shared/UI/a.png"),
            Some(out.join("Shared/UI/a.png"))
        );
        assert_eq!(
            at("Data/Shared/Language/en.lang"),
            Some(out.join("Shared/Language/en.lang"))
        );
        assert_eq!(at("Client/Data/Editor/e.txt"), None);
        assert_eq!(at("Assets.zip"), None);
        assert_eq!(at("Client/MyData/Game/x"), None);
        assert_eq!(at("Client/Data/Game/../../etc/passwd"), None);
    }

    #[test]
    fn unpacks_the_client_build() {
        let dir = temp("client-build");
        let patch = dir.join("client-7.pwr");
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../aerie-auth/tests/data/zstd.pwr");
        std::fs::copy(&fixture, &patch).unwrap();
        // A broken Assets.zip in the build is not kept.
        unpack_client(&patch, &dir, 7, true).unwrap();
        let kept = client_data(&dir).unwrap();
        assert_eq!(kept, client_data_dir(&dir));
        assert_eq!(
            std::fs::read_to_string(kept.join("Game/Interface/Hud/Hud.ui")).unwrap(),
            "<ui hud/>\n"
        );
        assert_eq!(
            std::fs::metadata(kept.join("Shared/UI/big.bin"))
                .unwrap()
                .len(),
            5_000_000
        );
        assert!(!kept.join("Editor").exists());
        assert!(!assets_file(&dir).exists());
        assert!(!dir.join("Assets.zip.client").exists());
        assert!(!patch.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
