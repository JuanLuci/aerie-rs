//! An installation's `Assets.zip`.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    sync::Arc,
};

use crate::Result;

/// A reader over the shared file that reads at its own position, so that
/// copies of the archive can read entries on several threads at once.
#[derive(Clone)]
struct At {
    file: Arc<File>,
    pos: u64,
    len: u64,
}

impl Read for At {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::read_at(&*self.file, buf, self.pos)?;
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_read(&*self.file, buf, self.pos)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for At {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let p = match to {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        self.pos = p.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before 0"))?;
        Ok(self.pos)
    }
}

/// Entries can be read from several threads at once: each read works on a
/// cheap copy of the archive (the directory is shared).
pub struct Pack {
    zip: zip::ZipArchive<At>,
    names: Vec<String>,
}

impl Pack {
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        let zip = zip::ZipArchive::new(At {
            file: Arc::new(file),
            pos: 0,
            len,
        })?;
        let names = zip.file_names().map(str::to_owned).collect();
        Ok(Self { zip, names })
    }

    /// The usual place of `Assets.zip` in a Windows installation, if present.
    pub fn default_path() -> Option<std::path::PathBuf> {
        let appdata = std::env::var_os("APPDATA")?;
        let p = Path::new(&appdata).join("Hytale/install/release/package/game/latest/Assets.zip");
        p.exists().then_some(p)
    }

    /// Entry names under `prefix` (a folder, without trailing slash) ending in `ext`.
    pub fn list(&self, prefix: &str, ext: &str) -> Vec<&str> {
        let prefix = format!("{prefix}/");
        self.names
            .iter()
            .filter(|n| n.starts_with(&prefix) && n.ends_with(ext))
            .map(String::as_str)
            .collect()
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        let mut zip = self.zip.clone();
        let mut f = zip.by_name(name)?;
        let mut v = Vec::with_capacity(f.size() as usize);
        f.read_to_end(&mut v)?;
        Ok(v)
    }

    /// A content identity of the archive, independent of where the file
    /// lives or when it was written: a 128-bit fold over every entry's name,
    /// CRC-32 and uncompressed size, in the central directory's order. Two
    /// installs of the same `Assets.zip` share it, so a cache built from one
    /// (or shipped with the app) serves the other, and a re-download that
    /// only changes the file's timestamp keeps the cache warm.
    pub fn content_digest(&self) -> [u8; 16] {
        // Two interleaved FNV-1a lanes; cheap, no crypto dependency, and the
        // start-up cache key folds the stable `CODE_HASH`/version in besides.
        let (mut lo, mut hi): (u64, u64) = (0xcbf2_9ce4_8422_2325, 0x8422_2325_cbf2_9ce4);
        let mut fold = |b: &[u8], h: &mut u64| {
            for &x in b {
                *h = (*h ^ x as u64).wrapping_mul(0x100_0000_01b3);
            }
        };
        let mut zip = self.zip.clone();
        for i in 0..zip.len() {
            // Metadata only (name, CRC, size from the central directory); the
            // entry's bytes are never decompressed.
            let Ok(f) = zip.by_index(i) else { continue };
            fold(f.name().as_bytes(), &mut lo);
            fold(&f.crc32().to_le_bytes(), &mut hi);
            fold(&f.size().to_le_bytes(), &mut lo);
            hi = hi.rotate_left(13) ^ lo;
        }
        let mut out = [0u8; 16];
        out[..8].copy_from_slice(&lo.to_le_bytes());
        out[8..].copy_from_slice(&hi.to_le_bytes());
        out
    }

    /// Gives an entry's bytes to `f` a piece at a time, without holding the
    /// whole file (some are megabytes).
    pub fn read_chunks(&self, name: &str, mut f: impl FnMut(&[u8])) -> Result<()> {
        let mut zip = self.zip.clone();
        let mut file = zip.by_name(name)?;
        let mut buf = vec![0; 64 << 10];
        loop {
            match file.read(&mut buf) {
                Ok(0) => return Ok(()),
                Ok(n) => f(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
}
