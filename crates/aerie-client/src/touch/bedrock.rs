//! Bedrock's touch buttons, opt-in: fetched on the device from Mojang's public
//! bedrock-samples repository, never shipped. `assets/bedrock-buttons.json`
//! pins one revision and names each file with its git blob SHA-1 and size
//! (made by `tools/bedrock_buttons_manifest.py`); every file is checked before
//! it is kept, the repository's LICENSE.md is kept beside them, and nothing
//! is installed unless all of it arrived intact. The scheme follows the
//! Starling MIT snapshot's; the code and the manifest are Aerie's own.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

pub const MANIFEST: &str = include_str!("../../assets/bedrock-buttons.json");
/// Where the files are served from: `<BASE>/<repository>/<revision>/<path>`.
pub const BASE: &str = "https://raw.githubusercontent.com";

#[derive(Clone, Debug, Deserialize)]
pub struct Entry {
    pub source: String,
    pub sha1: String,
    pub size: u64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct File {
    pub name: String,
    #[serde(flatten)]
    pub entry: Entry,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub repository: String,
    pub revision: String,
    pub license: Entry,
    pub files: Vec<File>,
}

impl Manifest {
    pub fn builtin() -> Self {
        serde_json::from_str(MANIFEST).expect("assets/bedrock-buttons.json")
    }
}

/// The folder the buttons live in, in the app's private folder.
pub fn folder(data: &Path) -> PathBuf {
    data.join("bedrock-buttons")
}

const LICENSE_FILE: &str = "LICENSE.md";
/// Written last: the revision the folder holds.
const REVISION_FILE: &str = "REVISION";

/// git's name for `bytes`: the SHA-1 of `blob <length>\0` and them.
pub fn blob_sha1(bytes: &[u8]) -> String {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY);
    ctx.update(format!("blob {}\0", bytes.len()).as_bytes());
    ctx.update(bytes);
    ctx.finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn matches(e: &Entry, bytes: &[u8]) -> bool {
    bytes.len() as u64 == e.size && blob_sha1(bytes) == e.sha1
}

/// The buttons in `data`, by name, when every file of `m` is there and
/// intact; `None` otherwise (never fetched, another revision, or damaged).
pub fn load(data: &Path, m: &Manifest) -> Option<HashMap<String, Vec<u8>>> {
    let dir = folder(data);
    let rev = std::fs::read_to_string(dir.join(REVISION_FILE)).ok()?;
    if rev.trim() != m.revision {
        return None;
    }
    let license = std::fs::read(dir.join(LICENSE_FILE)).ok()?;
    if !matches(&m.license, &license) {
        return None;
    }
    let mut out = HashMap::new();
    for f in &m.files {
        let bytes = std::fs::read(dir.join(format!("{}.png", f.name))).ok()?;
        if !matches(&f.entry, &bytes) {
            log::warn!("Bedrock button {} does not match the manifest", f.name);
            return None;
        }
        out.insert(f.name.clone(), bytes);
    }
    Some(out)
}

/// Fetches every file of `m` from `base` into `data` and installs them, all
/// or nothing. The number of buttons written.
pub async fn fetch(http: &reqwest::Client, base: &str, m: &Manifest, data: &Path) -> Result<usize> {
    let get = |e: &Entry| {
        let url = format!("{base}/{}/{}/{}", m.repository, m.revision, e.source);
        let e = e.clone();
        async move {
            let r = http
                .get(&url)
                .send()
                .await
                .with_context(|| e.source.clone())?;
            if !r.status().is_success() {
                bail!("{}: HTTP {}", e.source, r.status());
            }
            let bytes = r.bytes().await.with_context(|| e.source.clone())?;
            if !matches(&e, &bytes) {
                bail!("{}: not the file the manifest names", e.source);
            }
            Ok::<_, anyhow::Error>(bytes.to_vec())
        }
    };
    let part = data.join("bedrock-buttons.part");
    let _ = std::fs::remove_dir_all(&part);
    std::fs::create_dir_all(&part).with_context(|| part.display().to_string())?;
    let result = async {
        for f in &m.files {
            let bytes = get(&f.entry).await?;
            std::fs::write(part.join(format!("{}.png", f.name)), bytes)?;
        }
        // The terms the textures come with, beside them.
        std::fs::write(part.join(LICENSE_FILE), get(&m.license).await?)?;
        std::fs::write(part.join(REVISION_FILE), &m.revision)?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(&part);
        return Err(e);
    }
    let dir = folder(data);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(&part, &dir).with_context(|| dir.display().to_string())?;
    Ok(m.files.len())
}

/// A client for GitHub's raw files: its own name, no account headers.
pub fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("aerie-client")
        .timeout(Duration::from_secs(30))
        .build()
        .expect("http client")
}

/// Whether the buttons of `m` are in `data` and intact: Bedrock can be
/// switched on without asking again or downloading anything.
pub fn installed(data: &Path, m: &Manifest) -> bool {
    load(data, m).is_some()
}

type Done = mpsc::Sender<Result<(), String>>;
/// Who waits for the download under way; `None` when none is.
static WAITING: Mutex<Option<Vec<Done>>> = Mutex::new(None);

/// [`fetch`] on a thread of its own; the result arrives on the channel. Only
/// one download runs at a time: asked again while one is under way (the menu
/// started it, then the game wants the buttons), the caller waits for it.
pub fn start(data: PathBuf) -> mpsc::Receiver<Result<(), String>> {
    let (tx, rx) = mpsc::channel();
    {
        let mut w = WAITING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = w.as_mut() {
            list.push(tx);
            return rx;
        }
        *w = Some(vec![tx]);
    }
    std::thread::spawn(move || {
        let m = Manifest::builtin();
        let r = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(anyhow::Error::from)
            .and_then(|rt| rt.block_on(fetch(&http(), BASE, &m, &data)))
            .and_then(|n| {
                load(&data, &m)
                    .map(|_| n)
                    .ok_or_else(|| anyhow!("written but not readable"))
            });
        let r = match r {
            Ok(n) => {
                log::info!("Bedrock touch buttons fetched ({n} files, {})", m.revision);
                Ok(())
            }
            Err(e) => {
                log::warn!("Bedrock touch buttons not fetched: {e:#}");
                Err(format!("{e:#}"))
            }
        };
        let list = WAITING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .unwrap_or_default();
        for tx in list {
            let _ = tx.send(r.clone());
        }
    });
    rx
}

/// A made-up set of buttons installed in `data` as a download leaves them,
/// and the manifest that names them (tests: nothing of Mojang's).
#[cfg(test)]
pub fn install_fake(data: &Path) -> Manifest {
    let body = b"fake up".to_vec();
    let lic = b"made-up terms".to_vec();
    let entry = |b: &[u8], source: &str| Entry {
        source: source.into(),
        sha1: blob_sha1(b),
        size: b.len() as u64,
    };
    let m = Manifest {
        repository: "test/repo".into(),
        revision: "abc".into(),
        license: entry(&lic, "LICENSE.md"),
        files: vec![File {
            name: "up".into(),
            entry: entry(&body, "textures/up.png"),
        }],
    };
    let dir = folder(data);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("up.png"), &body).unwrap();
    std::fs::write(dir.join(LICENSE_FILE), &lic).unwrap();
    std::fs::write(dir.join(REVISION_FILE), &m.revision).unwrap();
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn a_blob_is_named_as_git_names_it() {
        // `git hash-object` of "hello\n".
        assert_eq!(
            blob_sha1(b"hello\n"),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
    }

    #[test]
    fn the_builtin_manifest_pins_a_revision_and_names_every_icon() {
        let m = Manifest::builtin();
        assert_eq!(m.repository, "Mojang/bedrock-samples");
        assert_eq!(m.revision.len(), 40);
        assert_eq!(m.license.source, "LICENSE.md");
        for f in &m.files {
            assert_eq!(f.entry.sha1.len(), 40, "{}", f.name);
            assert!(f.entry.source.ends_with(".png"), "{}", f.name);
        }
        for name in super::super::art::BEDROCK_NAMES {
            assert!(m.files.iter().any(|f| f.name == *name), "{name}");
        }
    }

    /// A made-up repository: names to bytes, nothing of Mojang's.
    fn fake() -> (Manifest, HashMap<String, Vec<u8>>) {
        let mut files = HashMap::new();
        let mut list = Vec::new();
        for (name, body) in [("up", b"fake up".as_slice()), ("down", b"fake down")] {
            let source = format!("textures/{name}.png");
            list.push(File {
                name: name.into(),
                entry: Entry {
                    source: source.clone(),
                    sha1: blob_sha1(body),
                    size: body.len() as u64,
                },
            });
            files.insert(format!("/test/repo/abc/{source}"), body.to_vec());
        }
        let lic = b"made-up terms".to_vec();
        files.insert("/test/repo/abc/LICENSE.md".into(), lic.clone());
        let m = Manifest {
            repository: "test/repo".into(),
            revision: "abc".into(),
            license: Entry {
                source: "LICENSE.md".into(),
                sha1: blob_sha1(&lic),
                size: lic.len() as u64,
            },
            files: list,
        };
        (m, files)
    }

    /// Serves `files` over HTTP on a free local port until the test ends.
    fn serve(files: HashMap<String, Vec<u8>>) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("").to_owned();
                let reply = match files.get(&path) {
                    Some(b) => {
                        let mut r = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            b.len()
                        )
                        .into_bytes();
                        r.extend_from_slice(b);
                        r
                    }
                    None => {
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec()
                    }
                };
                let _ = s.write_all(&reply);
            }
        });
        format!("http://{addr}")
    }

    /// No proxy: the fake server is on this machine.
    fn local() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aerie-bedrock-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn run<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn fetched_files_are_checked_kept_with_their_licence_and_loaded() {
        let (m, files) = fake();
        let base = serve(files);
        let data = temp_dir("ok");
        assert!(load(&data, &m).is_none());
        assert_eq!(run(fetch(&local(), &base, &m, &data)).unwrap(), 2);
        let got = load(&data, &m).unwrap();
        assert_eq!(got["up"], b"fake up");
        assert_eq!(
            std::fs::read(folder(&data).join("LICENSE.md")).unwrap(),
            b"made-up terms"
        );
        // A damaged file is noticed on the next start.
        std::fs::write(folder(&data).join("down.png"), b"changed").unwrap();
        assert!(load(&data, &m).is_none());
        // Another revision is not this one.
        let mut other = m.clone();
        other.revision = "def".into();
        std::fs::write(folder(&data).join("down.png"), b"fake down").unwrap();
        assert!(load(&data, &m).is_some());
        assert!(load(&data, &other).is_none());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn a_wrong_hash_installs_nothing() {
        let (m, mut files) = fake();
        files.insert(
            "/test/repo/abc/textures/down.png".into(),
            b"tampered".to_vec(),
        );
        let base = serve(files);
        let data = temp_dir("bad");
        let e = run(fetch(&local(), &base, &m, &data)).unwrap_err();
        assert!(format!("{e:#}").contains("down.png"), "{e:#}");
        assert!(!folder(&data).exists());
        assert!(!data.join("bedrock-buttons.part").exists());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn offline_installs_nothing() {
        let (m, _) = fake();
        // A port nothing listens on.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        drop(l);
        let data = temp_dir("offline");
        assert!(run(fetch(&local(), &base, &m, &data)).is_err());
        assert!(load(&data, &m).is_none());
        let _ = std::fs::remove_dir_all(&data);
    }
}
