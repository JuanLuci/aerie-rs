//! Downloads the macOS arm64 client build with the player's own Hytale
//! login and keeps what the loader needs: the program and its libraries
//! (not the game data). Run on any computer the patch host serves:
//!
//! `aerie-fetch-mac [OUT_DIR]` (default `hytale-macos` here).
//!
//! It also writes `files.txt`: every file of the build with its size, kept
//! or not.

use std::io::Write;
use std::path::{Path, PathBuf};

use aerie_auth::game;
use aerie_auth::oauth::OAuth;

/// The platform names of the macOS Apple Silicon build.
const OS: &str = "darwin";
const ARCH: &str = "arm64";

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("\nerror: {e}");
        pause();
        std::process::exit(1);
    }
    pause();
}

/// Keeps a double-clicked window open until Enter.
fn pause() {
    eprintln!("\nPress Enter to close.");
    let _ = std::io::stdin().read_line(&mut String::new());
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let out = PathBuf::from(std::env::args().nth(1).unwrap_or("hytale-macos".into()));
    std::fs::create_dir_all(&out)?;
    let http = aerie_auth::http();
    // Builds are listed only to the launcher's login, not the server's.
    let oauth = OAuth::launcher(http.clone());
    let tokens = login(&oauth).await?;
    let version = game::launcher_version(&http).await;
    // Cloudflare answers 429 (error 1015) for a while after many requests
    // from one address: wait it out instead of asking again at once.
    let mut wait = 60u64;
    let (status, body) = loop {
        let (status, body) = game::launcher_patches(
            &http,
            &tokens,
            OS,
            ARCH,
            game::DEFAULT_PATCHLINE,
            version.as_deref(),
        )
        .await?;
        if status != 429 || wait > 960 {
            break (status, body);
        }
        println!(
            "The service asks to slow down (429); trying again in {} min...",
            wait / 60
        );
        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
        wait *= 2;
    };
    let short = |s: &str| s.chars().take(1500).collect::<String>();
    if !(200..300).contains(&status) {
        return Err(format!("the patch list answered {status}: {}", short(&body)).into());
    }
    let listed: serde_json::Value = serde_json::from_str(&body)?;
    let (build, url) = game::fresh_install(&listed)
        .ok_or_else(|| format!("no full macOS build in the patch list: {}", short(&body)))?;
    println!("macOS build {build} found.");
    let patch = out.join(format!("macos-{build}.pwr"));
    if !patch.exists() {
        println!("Downloading (about 2 GB)...");
        let dl = game::download_client();
        let mut last = 0u64;
        let mut progress = |done: u64, total: Option<u64>| {
            if done >= last + (50 << 20) || Some(done) == total {
                last = done;
                match total {
                    Some(t) => print!("\r  {} / {} MB   ", done >> 20, t >> 20),
                    None => print!("\r  {} MB   ", done >> 20),
                }
                let _ = std::io::stdout().flush();
            }
        };
        game::download_with(
            &dl,
            || std::future::ready(Ok(url.clone())),
            None,
            &patch,
            &mut progress,
            &mut || println!("\n  connection lost, trying again..."),
            game::Patience::default(),
        )
        .await?;
        println!();
    }
    println!("Unpacking the program and its libraries...");
    let keep_dir = out.join("HytaleClient");
    let mut list = String::new();
    let mut kept = 0u64;
    aerie_auth::pwr::unpack(
        &patch,
        |e| {
            let keep = wanted(&e.path, e.size);
            list.push_str(&format!(
                "{} {} {:o} {}\n",
                if keep { "kept" } else { "skip" },
                e.size,
                e.mode,
                e.path
            ));
            if keep {
                kept += e.size;
                Some(keep_dir.join(&e.path))
            } else {
                None
            }
        },
        |_, _| {},
    )?;
    std::fs::write(out.join("files.txt"), &list)?;
    println!(
        "Done: {} MB kept in {}.\nZip that folder together with files.txt and send it.",
        kept >> 20,
        keep_dir.display()
    );
    println!("(The .pwr file can be deleted.)");
    Ok(())
}

/// Where the login is kept between runs: next to the program, never in
/// the output folder (it is a password-like secret; do not share it).
fn login_file() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("aerie-launcher-login.json")))
        .unwrap_or_else(|| PathBuf::from("aerie-launcher-login.json"))
}

/// The saved login (renewed when it has expired), else a new one.
async fn login(oauth: &OAuth) -> Result<aerie_auth::oauth::Tokens, Box<dyn std::error::Error>> {
    let path = login_file();
    if let Ok(raw) = std::fs::read(&path)
        && let Ok(saved) = serde_json::from_slice::<aerie_auth::oauth::Tokens>(&raw)
    {
        if !saved.expires_soon() {
            println!("Using the saved login.");
            return Ok(saved);
        }
        match oauth.refresh(&saved).await {
            Ok(t) => {
                println!("Saved login renewed.");
                std::fs::write(&path, serde_json::to_vec(&t)?)?;
                return Ok(t);
            }
            Err(e) => println!("The saved login no longer works ({e}); logging in again."),
        }
    }
    let pending = aerie_auth::launcher::start(oauth).await?;
    println!(
        "Log in to your Hytale account in the browser (opening it now).\nIf it does not open, copy this link into it:\n\n  {}\n",
        pending.link
    );
    open_browser(&pending.link);
    println!("Waiting for the login...");
    let tokens = pending.finish(oauth).await?;
    println!("Logged in (saved in {}).", path.display());
    std::fs::write(&path, serde_json::to_vec(&tokens)?)?;
    Ok(tokens)
}

/// Opens `link` in the default browser (best effort).
fn open_browser(link: &str) {
    #[cfg(windows)]
    let r = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", link])
        .spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(link).spawn();
    #[cfg(not(any(windows, target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(link).spawn();
    let _ = r;
}

/// The program, its libraries and small metadata; not the game's data.
fn wanted(path: &str, size: u64) -> bool {
    let p = Path::new(path);
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let in_data = path.split('/').any(|c| c == "Data" || c == "Assets.zip");
    if in_data {
        return false;
    }
    name.ends_with(".dylib")
        || name.ends_with(".plist")
        || name.ends_with(".json") && size < (1 << 20)
        || path.contains("/MacOS/")
        || path.contains("/Frameworks/")
        || size < (4 << 20) && !name.ends_with(".png") && !name.ends_with(".ogg")
}
