//! The game package: the files a server needs (the assets, the server jar),
//! fetched with the account's own login, as the official server's update
//! module does (spec 26). The account service lists the release channels
//! ("patchlines") the account may use and hands out short-lived signed links
//! to a channel's version manifest and to its package; the manifest gives
//! the package's SHA-256, checked after the download.

use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tracing::{info, warn};

use crate::oauth::Tokens;
use crate::{ACCOUNT_DATA, Error, Result, USER_AGENT, check};

/// The channel the official server follows when none is set.
pub const DEFAULT_PATCHLINE: &str = "release";

/// A release channel the account may use.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Patchline {
    pub name: String,
    /// When the account stops having it (milliseconds since the epoch), or 0.
    #[serde(default)]
    pub expires_at: i64,
}

#[derive(Deserialize)]
struct Patchlines {
    #[serde(default)]
    patchlines: Vec<Patchline>,
}

/// A channel's current version and where its package is.
#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub version: String,
    /// The package's path in the account service (not a link: it is signed
    /// separately, see `signed_url`).
    pub download_url: String,
    pub sha256: Option<String>,
}

#[derive(Deserialize)]
struct Signed {
    url: String,
}

/// The channels this account may download.
pub async fn patchlines(http: &reqwest::Client, oauth: &Tokens) -> Result<Vec<Patchline>> {
    let r = http
        .get(format!("{ACCOUNT_DATA}/my-account/get-patchlines"))
        .bearer_auth(&oauth.access_token)
        .header("Accept", "application/json")
        .send()
        .await?;
    Ok(check("patchlines", r)
        .await?
        .json::<Patchlines>()
        .await?
        .patchlines)
}

/// A short-lived link to a file of the game's storage.
pub async fn signed_url(http: &reqwest::Client, oauth: &Tokens, path: &str) -> Result<String> {
    let r = http
        .get(format!("{ACCOUNT_DATA}/game-assets/{path}"))
        .bearer_auth(&oauth.access_token)
        .header("Accept", "application/json")
        .send()
        .await?;
    Ok(check("signed link", r).await?.json::<Signed>().await?.url)
}

/// The current version of a channel.
pub async fn manifest(http: &reqwest::Client, oauth: &Tokens, patchline: &str) -> Result<Manifest> {
    let url = signed_url(http, oauth, &format!("version/{patchline}.json")).await?;
    let r = http
        .get(url)
        .header("Accept", "application/json")
        .send()
        .await?;
    Ok(check("version manifest", r)
        .await?
        .json::<Manifest>()
        .await?)
}

/// A client for large downloads: no limit on the whole transfer (the
/// package is gigabytes), only on connecting and on a stalled read.
pub fn download_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        .build()
        .expect("http client")
}

/// Progress of a download: bytes on disk, and the total once known.
pub type Progress<'a> = &'a mut (dyn FnMut(u64, Option<u64>) + Send);

/// How many times a dropped download is resumed before giving up.
const ATTEMPTS: u32 = 8;

/// Downloads a manifest's package to `dest`, resuming from what an earlier
/// attempt left in `dest.part`, then checks its SHA-256. Each attempt asks
/// for a new signed link, since links expire.
pub async fn download(
    http: &reqwest::Client,
    oauth: &Tokens,
    manifest: &Manifest,
    dest: &Path,
    progress: Progress<'_>,
) -> Result<()> {
    download_from(
        http,
        || signed_url(http, oauth, &manifest.download_url),
        manifest.sha256.as_deref(),
        dest,
        progress,
    )
    .await
}

/// The same download from any source of links: `link` gives a fresh link
/// for each attempt. The file is checked against `sha256` when it is given.
pub async fn download_from<F, Fut>(
    http: &reqwest::Client,
    mut link: F,
    sha256: Option<&str>,
    dest: &Path,
    progress: Progress<'_>,
) -> Result<()>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<String>>,
{
    let part = dest.with_extension("part");
    let mut attempt = 0;
    loop {
        attempt += 1;
        match fetch_into(http, link().await, &part, progress).await {
            Ok(()) => break,
            Err(e) if attempt < ATTEMPTS && retryable(&e) => {
                warn!(
                    "download interrupted ({e}); resuming, attempt {}",
                    attempt + 1
                );
                tokio::time::sleep(Duration::from_secs(2 * attempt as u64)).await;
            }
            Err(e) => return Err(e),
        }
    }
    if let Some(want) = sha256 {
        info!("checking the package's SHA-256");
        let got = sha256_file(&part).await?;
        if !got.eq_ignore_ascii_case(want) {
            // A bad file is not resumed from: the next try starts over.
            tokio::fs::remove_file(&part).await?;
            return Err(Error::BadPackage(format!("SHA-256 {got}, expected {want}")));
        }
    }
    tokio::fs::rename(&part, dest).await?;
    Ok(())
}

fn retryable(e: &Error) -> bool {
    match e {
        Error::Http(_) | Error::Io(_) => true,
        Error::Status { status, .. } => *status >= 500 || *status == 403,
        _ => false,
    }
}

async fn fetch_into(
    http: &reqwest::Client,
    url: Result<String>,
    part: &Path,
    progress: Progress<'_>,
) -> Result<()> {
    let have = match tokio::fs::metadata(part).await {
        Ok(m) => m.len(),
        Err(_) => 0,
    };
    let mut req = http.get(url?);
    if have > 0 {
        req = req.header("Range", format!("bytes={have}-"));
    }
    let mut r = check("package", req.send().await?).await?;
    // 206: the rest of the file; 200: the whole file (the store ignored the
    // range), so start over.
    let resumed = have > 0 && r.status().as_u16() == 206;
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(resumed)
        .truncate(!resumed)
        .open(part)
        .await?;
    let mut done = if resumed { have } else { 0 };
    let total = r.content_length().map(|n| n + done);
    progress(done, total);
    while let Some(chunk) = r.chunk().await? {
        file.write_all(&chunk).await?;
        done += chunk.len() as u64;
        progress(done, total);
    }
    file.flush().await?;
    if let Some(t) = total
        && done != t
    {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            format!("got {done} of {t} bytes"),
        )));
    }
    Ok(())
}

/// The SHA-256 of a file, in lowercase hex.
pub async fn sha256_file(path: &Path) -> Result<String> {
    let mut f = tokio::fs::File::open(path).await?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_answers() {
        let p: Patchlines = serde_json::from_str(
            r#"{"patchlines":[{"name":"release","expiresAt":0},{"name":"pre"}]}"#,
        )
        .unwrap();
        assert_eq!(p.patchlines.len(), 2);
        assert_eq!(p.patchlines[1].expires_at, 0);
        let m: Manifest = serde_json::from_str(
            r#"{"version":"1.2.3","download_url":"builds/x.zip","sha256":"AB"}"#,
        )
        .unwrap();
        assert_eq!(m.download_url, "builds/x.zip");
        let s: Signed = serde_json::from_str(r#"{"url":"https://example.invalid/a"}"#).unwrap();
        assert!(s.url.starts_with("https://"));
    }

    #[tokio::test]
    async fn hashes_a_file() {
        let dir = std::env::temp_dir().join(format!("aerie-hash-{}", std::process::id()));
        tokio::fs::write(&dir, b"abc").await.unwrap();
        assert_eq!(
            sha256_file(&dir).await.unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        tokio::fs::remove_file(&dir).await.unwrap();
    }

    /// A one-file server that cuts the first answer short, as a dropped
    /// connection would, and honours `Range` after that.
    async fn serve_cut_once(body: Vec<u8>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut first = true;
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = tokio::io::AsyncReadExt::read(&mut s, &mut buf)
                    .await
                    .unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                let from = req
                    .lines()
                    .find_map(|l| l.strip_prefix("range: bytes="))
                    .and_then(|r| r.trim_end_matches('-').parse::<usize>().ok());
                let rest = &body[from.unwrap_or(0)..];
                let head = match from {
                    Some(f) => format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {f}-{}/{}\r\n\r\n",
                        rest.len(),
                        body.len() - 1,
                        body.len()
                    ),
                    None => format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", rest.len()),
                };
                s.write_all(head.as_bytes()).await.unwrap();
                let send = if first { rest.len() / 2 } else { rest.len() };
                first = false;
                s.write_all(&rest[..send]).await.unwrap();
                s.flush().await.unwrap();
                // Dropping the socket ends the answer (early, the first time).
            }
        });
        format!("http://{addr}/package.zip")
    }

    fn test_dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("aerie-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[tokio::test]
    async fn resumes_a_cut_download_and_checks_it() {
        let body: Vec<u8> = (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect();
        let url = serve_cut_once(body.clone()).await;
        let dir = test_dir("resume");
        let dest = dir.join("package.zip");
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let sha = {
            let f = dir.join("whole");
            tokio::fs::write(&f, &body).await.unwrap();
            sha256_file(&f).await.unwrap()
        };
        let mut last = (0, None);
        let mut progress = |d: u64, t: Option<u64>| last = (d, t);
        download_from(
            &http,
            || {
                let u = url.clone();
                async move { Ok(u) }
            },
            Some(&sha),
            &dest,
            &mut progress,
        )
        .await
        .unwrap();
        assert_eq!(tokio::fs::read(&dest).await.unwrap(), body);
        assert_eq!(last, (body.len() as u64, Some(body.len() as u64)));
        assert!(!dest.with_extension("part").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_wrong_checksum_is_refused_and_not_kept() {
        let body = vec![1u8; 5000];
        let url = serve_cut_once(body).await;
        let dir = test_dir("badsum");
        let dest = dir.join("package.zip");
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let r = download_from(
            &http,
            || {
                let u = url.clone();
                async move { Ok(u) }
            },
            Some("00"),
            &dest,
            &mut |_, _| {},
        )
        .await;
        assert!(matches!(r, Err(Error::BadPackage(_))));
        assert!(!dest.exists() && !dest.with_extension("part").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
