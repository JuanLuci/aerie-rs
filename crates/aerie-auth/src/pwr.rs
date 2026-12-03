//! Patch files of the open `wharf` format (`.pwr`), the format the game's
//! own client build is published in (spec 26, "the client build").
//!
//! Only a fresh install is supported: a patch from nothing (an empty old
//! version) holds every file of the new version as plain data, so no old
//! files are read. The caller chooses which files to keep and where; the
//! others are read past without being written.
//!
//! Layout, all little-endian:
//! - the magic number `0x0FEF5F00` (32 bits);
//! - the header, a length-prefixed message: the compression used for the rest;
//! - the rest, compressed: the old version's file list, the new version's
//!   file list, then for each new file a sync header followed by its
//!   operations, ending with the "done" operation.
//!
//! Messages are protocol buffers, each preceded by its length as a varint.

use std::cell::Cell;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The magic number at the start of a patch file.
pub const PATCH_MAGIC: u32 = 0x0FEF_5F00;

/// Compression of the patch body.
const NONE: u64 = 0;
const BROTLI: u64 = 1;
const GZIP: u64 = 2;
const ZSTD: u64 = 3;

/// Sync header types.
const RSYNC: u64 = 0;
/// Sync operation types.
const BLOCK_RANGE: u64 = 0;
const DATA: u64 = 1;
const DONE: u64 = 2049;

/// The largest message accepted: a data operation holds at most 4 MiB.
const MAX_MESSAGE: u64 = 64 << 20;

fn bad(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

/// One file of a version.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    /// Its path in the version, with `/` separators.
    pub path: String,
    pub mode: u32,
    pub size: u64,
}

/// A version's contents.
#[derive(Clone, Debug, Default)]
pub struct Container {
    pub files: Vec<Entry>,
    pub dirs: Vec<String>,
    pub size: u64,
}

/// What `unpack` did.
#[derive(Clone, Debug, Default)]
pub struct Unpacked {
    /// Every file of the new version.
    pub files: Vec<Entry>,
    /// Where the kept ones were written.
    pub written: Vec<PathBuf>,
}

/// Reads the patch at `patch` (a fresh install) and writes each file for
/// which `place` gives a destination. Each file is written next to its
/// destination first and moved there once complete, so a cut never leaves a
/// half file under the real name. `progress` gets the patch bytes read and
/// the patch's size.
pub fn unpack(
    patch: &Path,
    place: impl FnMut(&Entry) -> Option<PathBuf>,
    progress: impl FnMut(u64, u64),
) -> io::Result<Unpacked> {
    let file = File::open(patch)?;
    let total = file.metadata()?.len();
    unpack_from(file, total, place, progress)
}

/// `unpack` from any reader of `total` bytes.
pub fn unpack_from(
    raw: impl Read,
    total: u64,
    mut place: impl FnMut(&Entry) -> Option<PathBuf>,
    mut progress: impl FnMut(u64, u64),
) -> io::Result<Unpacked> {
    let read = Rc::new(Cell::new(0));
    let mut raw = Counted {
        inner: BufReader::with_capacity(1 << 20, raw),
        read: read.clone(),
    };
    let mut magic = [0u8; 4];
    raw.read_exact(&mut magic)?;
    if u32::from_le_bytes(magic) != PATCH_MAGIC {
        return Err(bad("not a wharf patch (wrong magic number)"));
    }
    let mut buf = Vec::new();
    read_message(&mut raw, &mut buf)?;
    let algorithm = header_compression(&buf)?;
    let mut body: Box<dyn Read> = match algorithm {
        NONE => Box::new(raw),
        BROTLI => Box::new(brotli_decompressor::Decompressor::new(raw, 1 << 16)),
        GZIP => Box::new(flate2::read::GzDecoder::new(raw)),
        ZSTD => Box::new(zstd::stream::read::Decoder::new(raw)?),
        n => return Err(bad(format!("unknown patch compression {n}"))),
    };

    read_message(&mut body, &mut buf)?;
    let old = container(&buf)?;
    if !old.files.is_empty() {
        return Err(bad(
            "the patch updates an installed version; only a fresh install is supported",
        ));
    }
    read_message(&mut body, &mut buf)?;
    let new = container(&buf)?;

    let mut out = Unpacked {
        files: new.files.clone(),
        written: Vec::new(),
    };
    for (index, entry) in new.files.iter().enumerate() {
        read_message(&mut body, &mut buf)?;
        let (kind, file_index) = sync_header(&buf)?;
        if kind != RSYNC {
            return Err(bad(format!(
                "{}: a binary diff in a fresh install",
                entry.path
            )));
        }
        if file_index != index as u64 {
            return Err(bad(format!(
                "{}: sync header for file {file_index}, expected {index}",
                entry.path
            )));
        }
        let dest = place(entry);
        let mut writer = match &dest {
            Some(dest) => {
                if let Some(dir) = dest.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                Some(BufWriter::with_capacity(
                    1 << 20,
                    File::create(part_of(dest))?,
                ))
            }
            None => None,
        };
        let mut written = 0u64;
        loop {
            read_message(&mut body, &mut buf)?;
            let op = sync_op(&buf)?;
            match op.kind {
                DONE => break,
                DATA => {
                    written += op.data.len() as u64;
                    if let Some(w) = writer.as_mut() {
                        w.write_all(op.data)?;
                    }
                }
                BLOCK_RANGE => {
                    return Err(bad(format!(
                        "{}: copies blocks from an old version; only a fresh install is supported",
                        entry.path
                    )));
                }
                n => return Err(bad(format!("{}: unknown operation {n}", entry.path))),
            }
            progress(read.get(), total);
        }
        if written != entry.size {
            return Err(bad(format!(
                "{}: {written} bytes, the file list says {}",
                entry.path, entry.size
            )));
        }
        if let (Some(w), Some(dest)) = (writer, dest) {
            w.into_inner().map_err(|e| e.into_error())?.sync_all()?;
            std::fs::rename(part_of(&dest), &dest)?;
            out.written.push(dest);
        }
    }
    progress(total, total);
    Ok(out)
}

fn part_of(dest: &Path) -> PathBuf {
    let mut name = dest.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

/// A reader that counts the bytes read through it; the count stays
/// readable while the decompressor owns the reader.
struct Counted<R> {
    inner: R,
    read: Rc<Cell<u64>>,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read.set(self.read.get() + n as u64);
        Ok(n)
    }
}

fn read_varint(r: &mut impl Read) -> io::Result<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let mut b = [0u8];
        r.read_exact(&mut b)?;
        value |= u64::from(b[0] & 0x7f) << shift;
        if b[0] & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(bad("varint too long"))
}

fn read_message(r: &mut impl Read, buf: &mut Vec<u8>) -> io::Result<()> {
    let len = read_varint(r)?;
    if len > MAX_MESSAGE {
        return Err(bad(format!("a message of {len} bytes")));
    }
    buf.resize(len as usize, 0);
    r.read_exact(buf)
}

/// One field of a protocol buffer message.
enum Value<'a> {
    Int(u64),
    Bytes(&'a [u8]),
}

/// The fields of a protocol buffer message, in order.
struct Fields<'a> {
    rest: &'a [u8],
}

fn fields(msg: &[u8]) -> Fields<'_> {
    Fields { rest: msg }
}

impl<'a> Fields<'a> {
    fn varint(&mut self) -> io::Result<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let (&b, rest) = self
                .rest
                .split_first()
                .ok_or_else(|| bad("message cut short"))?;
            self.rest = rest;
            value |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(bad("varint too long"))
    }

    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.rest.len() < n {
            return Err(bad("message cut short"));
        }
        let (a, b) = self.rest.split_at(n);
        self.rest = b;
        Ok(a)
    }
}

impl<'a> Iterator for Fields<'a> {
    type Item = io::Result<(u64, Value<'a>)>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let field = (|| {
            let key = self.varint()?;
            let value = match key & 7 {
                0 => Value::Int(self.varint()?),
                1 => Value::Int(u64::from_le_bytes(self.take(8)?.try_into().unwrap())),
                2 => {
                    let n = self.varint()? as usize;
                    Value::Bytes(self.take(n)?)
                }
                5 => Value::Int(u64::from(u32::from_le_bytes(
                    self.take(4)?.try_into().unwrap(),
                ))),
                t => return Err(bad(format!("protocol buffer wire type {t}"))),
            };
            Ok((key >> 3, value))
        })();
        if field.is_err() {
            self.rest = &[];
        }
        Some(field)
    }
}

fn text(b: &[u8]) -> io::Result<String> {
    String::from_utf8(b.to_vec()).map_err(|_| bad("a path that is not UTF-8"))
}

/// The patch header: field 1 is the compression settings, whose field 1 is
/// the algorithm.
fn header_compression(msg: &[u8]) -> io::Result<u64> {
    let mut algorithm = NONE;
    for f in fields(msg) {
        if let (1, Value::Bytes(settings)) = f? {
            for g in fields(settings) {
                if let (1, Value::Int(a)) = g? {
                    algorithm = a;
                }
            }
        }
    }
    Ok(algorithm)
}

/// A file list: files (1), directories (2), symlinks (3), total size (16).
fn container(msg: &[u8]) -> io::Result<Container> {
    let mut c = Container::default();
    for f in fields(msg) {
        match f? {
            (1, Value::Bytes(file)) => {
                let mut e = Entry::default();
                for g in fields(file) {
                    match g? {
                        (1, Value::Bytes(p)) => e.path = text(p)?,
                        (2, Value::Int(m)) => e.mode = m as u32,
                        (3, Value::Int(s)) => e.size = s,
                        _ => {}
                    }
                }
                c.files.push(e);
            }
            (2, Value::Bytes(dir)) => {
                for g in fields(dir) {
                    if let (1, Value::Bytes(p)) = g? {
                        c.dirs.push(text(p)?);
                    }
                }
            }
            (16, Value::Int(s)) => c.size = s,
            _ => {}
        }
    }
    Ok(c)
}

/// A sync header: type (1), file index (16).
fn sync_header(msg: &[u8]) -> io::Result<(u64, u64)> {
    let (mut kind, mut index) = (RSYNC, 0);
    for f in fields(msg) {
        match f? {
            (1, Value::Int(k)) => kind = k,
            (16, Value::Int(i)) => index = i,
            _ => {}
        }
    }
    Ok((kind, index))
}

struct SyncOp<'a> {
    kind: u64,
    data: &'a [u8],
}

/// A sync operation: type (1), file index (2), block index (3), block span
/// (4), data (5).
fn sync_op(msg: &[u8]) -> io::Result<SyncOp<'_>> {
    let mut op = SyncOp {
        kind: BLOCK_RANGE,
        data: &[],
    };
    for f in fields(msg) {
        match f? {
            (1, Value::Int(k)) => op.kind = k,
            (5, Value::Bytes(d)) => op.data = d,
            _ => {}
        }
    }
    Ok(op)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aerie-pwr-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Patches made by the format's reference tool (from an empty version
    /// to a small tree), one per compression.
    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/data")
            .join(name)
    }

    fn check(patch: &Path) {
        let dir = temp(&patch.file_name().unwrap().to_string_lossy());
        let mut seen = 0;
        let got = unpack(
            patch,
            |e| {
                seen += 1;
                e.path
                    .starts_with("Client/Data/")
                    .then(|| dir.join(&e.path))
            },
            |_, _| {},
        )
        .unwrap();
        assert_eq!(seen, got.files.len());
        let paths: Vec<_> = got.files.iter().map(|e| e.path.as_str()).collect();
        assert!(paths.contains(&"Assets.zip"), "{paths:?}");
        assert!(!dir.join("Assets.zip").exists());
        let ui =
            std::fs::read_to_string(dir.join("Client/Data/Game/Interface/Hud/Hud.ui")).unwrap();
        assert_eq!(ui, "<ui hud/>\n");
        let big = std::fs::read(dir.join("Client/Data/Shared/UI/big.bin")).unwrap();
        assert_eq!(big.len(), 5_000_000);
        assert!(
            big.iter()
                .enumerate()
                .all(|(i, &b)| b == (i * 7 % 251) as u8)
        );
        assert_eq!(
            std::fs::read(dir.join("Client/Data/Shared/UI/empty.txt"))
                .unwrap()
                .len(),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unpacks_each_compression() {
        for name in ["brotli.pwr", "gzip.pwr", "zstd.pwr"] {
            check(&fixture(name));
        }
    }

    #[test]
    fn unpacks_an_uncompressed_patch() {
        // The zstd fixture with its body decompressed and its header saying so.
        let whole = std::fs::read(fixture("zstd.pwr")).unwrap();
        let mut r = &whole[4..];
        let mut header = Vec::new();
        read_message(&mut r, &mut header).unwrap();
        let body = zstd::decode_all(r).unwrap();
        let mut plain = whole[..4].to_vec();
        plain.extend([4, 0x0a, 2, 0x08, 0]);
        plain.extend(body);
        let dir = temp("plain");
        let path = dir.join("none.pwr");
        std::fs::write(&path, plain).unwrap();
        check(&path);
    }

    #[test]
    fn rejects_other_files_and_cut_patches() {
        let dir = temp("bad");
        let junk = dir.join("junk.pwr");
        std::fs::write(&junk, b"PK\x03\x04 not a patch").unwrap();
        assert!(unpack(&junk, |_| None, |_, _| {}).is_err());
        let whole = std::fs::read(fixture("zstd.pwr")).unwrap();
        let cut = dir.join("cut.pwr");
        std::fs::write(&cut, &whole[..whole.len() / 2]).unwrap();
        assert!(unpack(&cut, |e| Some(dir.join(&e.path)), |_, _| {}).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
