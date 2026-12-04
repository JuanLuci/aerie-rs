//! The game package: the files a server needs (the assets, the server jar),
//! fetched with the account's own login, as the official server's update
//! module does (spec 26). The account service lists the release channels
//! ("patchlines") the account may use and hands out short-lived signed links
//! to a channel's version manifest and to its package; the manifest gives
//! the package's SHA-256, checked after the download.

use std::path::Path;
use std::time::{Duration, Instant};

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

/// Where the client build is published: patch files of the open `wharf`
/// format (see `crate::pwr`), one per step between two builds, under
/// `{os}/{arch}/{channel}/{from}/{to}.pwr`; build 0 is "nothing installed".
pub const CLIENT_PATCHES: &str = "https://game-patches.hytale.com/patches";

/// The platform asked for. Every platform's build should carry the same `Data`
/// folder (interface documents, fonts, translations), which is all Aerie
/// keeps from it.
pub const CLIENT_OS: &str = "windows";
pub const CLIENT_ARCH: &str = "amd64";

/// The fresh-install patch of build `to`.
pub fn client_patch_url(channel: &str, to: u64) -> String {
    client_patch_url_on(CLIENT_OS, CLIENT_ARCH, channel, to)
}

/// The fresh-install patch of build `to` of another platform's client.
pub fn client_patch_url_on(os: &str, arch: &str, channel: &str, to: u64) -> String {
    format!("{CLIENT_PATCHES}/{os}/{arch}/{channel}/0/{to}.pwr")
}

/// The newest client build of `channel` and the link to its fresh-install
/// patch. The account service is asked first for the channel's patch set;
/// when it gives no patch link, the newest build is found by asking the
/// patch host which fresh-install patches exist (they are numbered from 1).
pub async fn client_patch(
    http: &reqwest::Client,
    oauth: &Tokens,
    channel: &str,
) -> Result<(u64, String)> {
    client_patch_on(http, oauth, CLIENT_OS, CLIENT_ARCH, channel).await
}

/// `client_patch` asked as the launcher when the login is its (`launcher`).
pub async fn client_patch_for(
    http: &reqwest::Client,
    oauth: &Tokens,
    channel: &str,
    launcher: bool,
) -> Result<(u64, String)> {
    client_patch_as(http, oauth, CLIENT_OS, CLIENT_ARCH, channel, launcher).await
}

/// `client_patch` for the client of platform `os`/`arch` (the macOS
/// arm64 build for the loader).
pub async fn client_patch_on(
    http: &reqwest::Client,
    oauth: &Tokens,
    os: &str,
    arch: &str,
    channel: &str,
) -> Result<(u64, String)> {
    client_patch_as(http, oauth, os, arch, channel, false).await
}

async fn client_patch_as(
    http: &reqwest::Client,
    oauth: &Tokens,
    os: &str,
    arch: &str,
    channel: &str,
    launcher: bool,
) -> Result<(u64, String)> {
    match listed_patches(http, oauth, os, arch, channel, launcher).await {
        Ok(Some(found)) => return Ok(found),
        Ok(None) => info!("the account service lists no client patch; asking the patch host"),
        Err(e) => {
            info!("no client patch list from the account service ({e}); asking the patch host")
        }
    }
    let url = |n| client_patch_url_on(os, arch, channel, n);
    let build = newest_build(|n| exists(http, url(n))).await?;
    Ok((build, url(build)))
}

/// The account service's raw answer about platform `os`/`arch`'s client
/// patches (for finding a platform's name).
pub async fn patches_answer(
    http: &reqwest::Client,
    oauth: &Tokens,
    os: &str,
    arch: &str,
    channel: &str,
) -> Result<(u16, String)> {
    let r = http
        .get(format!("{ACCOUNT_DATA}/patches/{os}/{arch}/{channel}/0"))
        .bearer_auth(&oauth.access_token)
        .header("Accept", "application/json")
        .send()
        .await?;
    let status = r.status().as_u16();
    Ok((status, r.text().await.unwrap_or_default()))
}

/// The launcher's published version (its patch requests name it).
pub async fn launcher_version(http: &reqwest::Client) -> Option<String> {
    let r = http
        .get("https://launcher.hytale.com/version/release/launcher.json?client_id=hytale-launcher")
        .send()
        .await
        .ok()?;
    let v: serde_json::Value = r.json().await.ok()?;
    fn find(v: &serde_json::Value) -> Option<String> {
        match v {
            serde_json::Value::Object(o) => o
                .get("version")
                .and_then(|x| x.as_str().map(str::to_owned).or_else(|| x.as_u64().map(|n| n.to_string())))
                .or_else(|| o.values().find_map(find)),
            serde_json::Value::Array(a) => a.iter().find_map(find),
            _ => None,
        }
    }
    find(&v)
}

/// The account service's patch list for platform `os`/`arch` as the
/// launcher asks for it (a launcher login, its headers): the status and the
/// raw answer, whose patch links are signed.
pub async fn launcher_patches(
    http: &reqwest::Client,
    oauth: &Tokens,
    os: &str,
    arch: &str,
    channel: &str,
    launcher_version: Option<&str>,
) -> Result<(u16, String)> {
    let mut q = http
        .get(format!("{ACCOUNT_DATA}/patches/{os}/{arch}/{channel}/0"))
        .bearer_auth(&oauth.access_token)
        .header("Accept", "application/json");
    if let Some(v) = launcher_version {
        q = q
            .header("User-Agent", format!("hytale-launcher/{v}"))
            .header("x-hytale-launcher-version", v)
            .header("x-hytale-launcher-branch", "release");
    }
    let r = q.send().await?;
    let status = r.status().as_u16();
    Ok((status, r.text().await.unwrap_or_default()))
}

async fn listed_patches(
    http: &reqwest::Client,
    oauth: &Tokens,
    os: &str,
    arch: &str,
    channel: &str,
    launcher: bool,
) -> Result<Option<(u64, String)>> {
    let req = http
        .get(format!("{ACCOUNT_DATA}/patches/{os}/{arch}/{channel}/0"))
        .bearer_auth(&oauth.access_token)
        .header("Accept", "application/json");
    let r = crate::as_launcher(http, req, launcher).await.send().await?;
    let v: serde_json::Value = check("client patches", r).await?.json().await?;
    Ok(fresh_install(&v))
}

/// The fresh-install patch (from build 0) of the highest build among the
/// links in an answer, whatever its exact shape.
pub fn fresh_install(v: &serde_json::Value) -> Option<(u64, String)> {
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::String(s) => out.push(s.clone()),
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            serde_json::Value::Object(o) => o.values().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut links = Vec::new();
    walk(v, &mut links);
    links
        .into_iter()
        .filter_map(|link| {
            let path = link.split('?').next()?.to_owned();
            let mut parts = path.rsplit('/');
            let to = parts.next()?.strip_suffix(".pwr")?.parse::<u64>().ok()?;
            (parts.next()? == "0").then_some((to, link))
        })
        .max_by_key(|(to, _)| *to)
}

/// Whether a link answers (only its first byte is asked for).
async fn exists(http: &reqwest::Client, url: String) -> Result<bool> {
    let r = http.get(&url).header("Range", "bytes=0-0").send().await?;
    match r.status().as_u16() {
        200..=299 => Ok(true),
        404 | 410 => Ok(false),
        // Some hosts refuse a missing file instead of saying it is missing;
        // a refused build 1 is reported (the host refused everything).
        403 => Ok(false),
        status => Err(Error::Status {
            what: "client patch",
            status,
            body: String::new(),
        }),
    }
}

/// The highest `n` for which `has(n)` is true, given that every build up to
/// it exists: doubles until a missing one, then halves the gap.
pub async fn newest_build<F, Fut>(mut has: F) -> Result<u64>
where
    F: FnMut(u64) -> Fut,
    Fut: std::future::Future<Output = Result<bool>>,
{
    if !has(1).await? {
        return Err(Error::BadPackage(
            "the patch host has no client build for this channel".into(),
        ));
    }
    let (mut good, mut bad) = (1u64, 2u64);
    while has(bad).await? {
        good = bad;
        bad *= 2;
        if bad > 1 << 20 {
            return Err(Error::BadPackage("no end to the client builds".into()));
        }
    }
    while bad - good > 1 {
        let mid = good + (bad - good) / 2;
        if has(mid).await? {
            good = mid;
        } else {
            bad = mid;
        }
    }
    Ok(good)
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

/// How a dropped download is retried: the person's phone loses its network
/// whenever the app goes to the background or the screen turns off, so the
/// download waits and resumes rather than failing.
#[derive(Clone, Copy, Debug)]
pub struct Patience {
    /// The first wait before a new attempt; each failure in a row adds one.
    pub step: Duration,
    /// The longest wait between attempts.
    pub max_wait: Duration,
    /// Give up when this long has passed with no new byte on disk.
    pub give_up_after: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self {
            step: Duration::from_secs(2),
            max_wait: Duration::from_secs(15),
            give_up_after: Duration::from_secs(15 * 60),
        }
    }
}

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
    download_with(
        http,
        || signed_url(http, oauth, &manifest.download_url),
        manifest.sha256.as_deref(),
        dest,
        progress,
        &mut || {},
        Patience::default(),
    )
    .await
}

/// The same download from any source of links: `link` gives a fresh link
/// for each attempt. The file is checked against `sha256` when it is given.
pub async fn download_from<F, Fut>(
    http: &reqwest::Client,
    link: F,
    sha256: Option<&str>,
    dest: &Path,
    progress: Progress<'_>,
) -> Result<()>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<String>>,
{
    download_with(
        http,
        link,
        sha256,
        dest,
        progress,
        &mut || {},
        Patience::default(),
    )
    .await
}

/// `download_from` with a say in the waiting: `lost` is called each time the
/// connection is lost and a new attempt is about to wait (the next
/// `progress` call means it is back), and `patience` sets how long to keep
/// trying. An answer that is not a connection problem (the package is
/// refused, a bad checksum) ends it at once.
pub async fn download_with<F, Fut>(
    http: &reqwest::Client,
    mut link: F,
    sha256: Option<&str>,
    dest: &Path,
    progress: Progress<'_>,
    lost: &mut (dyn FnMut() + Send),
    patience: Patience,
) -> Result<()>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<String>>,
{
    let part = dest.with_extension("part");
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let mut stalled_since = Instant::now();
    let mut failures = 0u32;
    loop {
        let before = size(&part);
        match fetch_into(http, link().await, &part, progress).await {
            Ok(()) => break,
            Err(e) if retryable(&e) => {
                // Bytes that arrived before the failure count as progress.
                if size(&part) > before {
                    stalled_since = Instant::now();
                    failures = 0;
                }
                if stalled_since.elapsed() >= patience.give_up_after {
                    return Err(e);
                }
                failures += 1;
                warn!("download interrupted ({e}); waiting to resume");
                lost();
                let wait = (patience.step * failures).min(patience.max_wait);
                tokio::time::sleep(wait).await;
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
    // 403: the signed link expired; the next attempt asks for a new one.
    e.is_transient() || matches!(e, Error::Status { status: 403, .. })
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

    #[test]
    fn picks_the_newest_fresh_install() {
        let v = serde_json::json!({"steps": [
            {"from": 0, "to": 3, "url": "https://h/p/windows/amd64/release/0/3.pwr?sig=x"},
            {"from": 3, "to": 4, "url": "https://h/p/windows/amd64/release/3/4.pwr"},
            {"url": "https://h/p/windows/amd64/release/0/12.pwr"},
        ]});
        let (to, link) = fresh_install(&v).unwrap();
        assert_eq!(to, 12);
        assert!(link.ends_with("/0/12.pwr"));
        assert!(fresh_install(&serde_json::json!({"x": "nothing"})).is_none());
    }

    #[test]
    fn finds_the_newest_build() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        for last in [1u64, 2, 3, 7, 8, 39, 1000] {
            let mut asked = 0;
            let got = rt
                .block_on(newest_build(|n| {
                    asked += 1;
                    async move { Ok(n <= last) }
                }))
                .unwrap();
            assert_eq!(got, last);
            assert!(asked < 30);
        }
        assert!(rt.block_on(newest_build(|_| async { Ok(false) })).is_err());
    }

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

    /// A server that closes the first `refuse` connections without a word
    /// (no network), then serves the file, cutting the next answer short.
    async fn serve_after_outage(body: Vec<u8>, refuse: usize) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut n = 0;
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                n += 1;
                if n <= refuse {
                    continue; // dropped
                }
                let mut buf = vec![0u8; 4096];
                let k = tokio::io::AsyncReadExt::read(&mut s, &mut buf)
                    .await
                    .unwrap();
                let req = String::from_utf8_lossy(&buf[..k]).to_ascii_lowercase();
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
                let send = if n == refuse + 1 {
                    rest.len() / 2
                } else {
                    rest.len()
                };
                s.write_all(&rest[..send]).await.unwrap();
                s.flush().await.unwrap();
            }
        });
        format!("http://{addr}/package.zip")
    }

    fn quick() -> Patience {
        Patience {
            step: Duration::from_millis(20),
            max_wait: Duration::from_millis(50),
            give_up_after: Duration::from_secs(30),
        }
    }

    #[tokio::test]
    async fn waits_out_a_lost_connection_and_resumes() {
        let body: Vec<u8> = (0..300_000u32).map(|i| (i * 11 % 241) as u8).collect();
        // Three refused connections, then a cut answer, then the rest.
        let url = serve_after_outage(body.clone(), 3).await;
        let dir = test_dir("outage");
        let dest = dir.join("package.zip");
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut lost = 0;
        download_with(
            &http,
            || {
                let u = url.clone();
                async move { Ok(u) }
            },
            None,
            &dest,
            &mut |_, _| {},
            &mut || lost += 1,
            quick(),
        )
        .await
        .unwrap();
        assert_eq!(tokio::fs::read(&dest).await.unwrap(), body);
        assert_eq!(lost, 4);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn gives_up_when_nothing_arrives_for_too_long() {
        let url = serve_after_outage(vec![1u8; 10], usize::MAX).await;
        let dir = test_dir("giveup");
        let dest = dir.join("package.zip");
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let r = download_with(
            &http,
            || {
                let u = url.clone();
                async move { Ok(u) }
            },
            None,
            &dest,
            &mut |_, _| {},
            &mut || {},
            Patience {
                give_up_after: Duration::from_millis(300),
                ..quick()
            },
        )
        .await;
        assert!(matches!(r, Err(Error::Http(_))));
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
