//! Aerie's chunk store (spec 49): what players changed in the world, kept
//! per column in region files of 32 × 32 columns under `<world>/chunks/`.
//! This module is the format and the files; `world/columns.rs` moves
//! columns between the files and the world's memory.
//!
//! A column's record lists, per section, the cells changed from the
//! generated terrain (block, rotation, filler), their support values,
//! block health, changed fluids and marked cells, then the column's block
//! state (as text) and the data other systems keep with the column.
//! Records are written whole; a region file is rewritten whole, to a
//! temporary file first, then renamed over the old one.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use anyhow::{Context, Result, bail};

/// Columns along each side of a region file.
pub const REGION: i32 = 32;
/// The first bytes of a region file.
const MAGIC: &[u8; 8] = b"AERIECR1";
/// The version of a column record.
const VERSION: u8 = 1;
/// Bytes of one entry in a region's index.
const ENTRY: usize = 15;
/// Records at least this long are compressed (when it makes them smaller).
const COMPRESS_FROM: usize = 64;
/// Cells in a section.
const CELLS: usize = 32 * 32 * 32;

/// A column (x, z) in columns.
pub type Col = (i32, i32);

/// One section's changes. Cells are indexes in the section
/// (`y << 10 | z << 5 | x`).
#[derive(Default, Debug, Clone, PartialEq)]
pub struct Section {
    /// Changed cells: (cell, block palette index, rotation, filler).
    pub blocks: Vec<(u16, u32, i32, i32)>,
    /// Support values (spec 10).
    pub support: Vec<(u16, u8)>,
    /// Health left of damaged blocks (1 is whole, spec 12).
    pub health: Vec<(u16, f32)>,
    /// Fluid cells changed from the generated terrain: (cell, fluid
    /// palette index, level).
    pub fluids: Vec<(u16, u32, u8)>,
    /// Cells marked for a block or fluid update.
    pub marks: Vec<u16>,
}

impl Section {
    fn is_empty(&self) -> bool {
        self.blocks.is_empty()
            && self.support.is_empty()
            && self.health.is_empty()
            && self.fluids.is_empty()
            && self.marks.is_empty()
    }
}

/// Keys by number, for the blocks or fluids of a record.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct Palette {
    pub keys: Vec<String>,
    index: HashMap<String, u32>,
}

impl Palette {
    /// The number of a key, added when new.
    pub fn of(&mut self, key: &str) -> u32 {
        if let Some(&i) = self.index.get(key) {
            return i;
        }
        let i = self.keys.len() as u32;
        self.keys.push(key.to_owned());
        self.index.insert(key.to_owned(), i);
        i
    }

    pub fn key(&self, i: u32) -> Option<&str> {
        self.keys.get(i as usize).map(String::as_str)
    }

    fn from_keys(keys: Vec<String>) -> Self {
        let index = keys
            .iter()
            .enumerate()
            .map(|(i, k)| (k.clone(), i as u32))
            .collect();
        Self { keys, index }
    }
}

/// What a column keeps: its changed sections, block state and extras.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct Column {
    /// Block keys (`air` for an emptied cell).
    pub blocks: Palette,
    /// Fluid keys (`Empty` for an emptied cell).
    pub fluids: Palette,
    /// By section y.
    pub sections: BTreeMap<i32, Section>,
    /// The block state of the column's blocks, as text (`world.rs`).
    pub states: String,
    /// Data other systems keep with the column, by name.
    pub extras: BTreeMap<String, Vec<u8>>,
}

impl Column {
    pub fn section(&mut self, cy: i32) -> &mut Section {
        self.sections.entry(cy).or_default()
    }

    /// Nothing to keep.
    pub fn is_empty(&self) -> bool {
        self.sections.values().all(Section::is_empty)
            && self.states.is_empty()
            && self.extras.is_empty()
    }

    /// The record's bytes (see the module's doc and spec 49).
    pub fn encode(&self) -> Vec<u8> {
        let mut o = vec![VERSION];
        strings(&mut o, &self.blocks.keys);
        strings(&mut o, &self.fluids.keys);
        let sections: Vec<(&i32, &Section)> = self
            .sections
            .iter()
            .filter(|(_, s)| !s.is_empty())
            .collect();
        varint(&mut o, sections.len() as u64);
        for (&cy, s) in sections {
            varint(&mut o, zigzag(cy));
            let mut blocks = s.blocks.clone();
            blocks.sort_by_key(|b| b.0);
            blocks.dedup_by_key(|b| b.0);
            // The changed cells as a list of steps, or as a mask of the
            // whole section when that is smaller.
            let mut list = Vec::new();
            cells(&mut list, blocks.iter().map(|b| b.0));
            if list.len() > CELLS / 8 + 1 {
                o.push(1);
                let mut mask = vec![0u8; CELLS / 8];
                for b in &blocks {
                    mask[b.0 as usize >> 3] |= 1 << (b.0 & 7);
                }
                o.extend_from_slice(&mask);
            } else {
                o.push(0);
                o.extend_from_slice(&list);
            }
            for &(_, p, r, f) in &blocks {
                let extra = r != 0 || f != 0;
                varint(&mut o, u64::from(p) << 1 | u64::from(extra));
                if extra {
                    varint(&mut o, zigzag(r));
                    varint(&mut o, zigzag(f));
                }
            }
            let mut support = s.support.clone();
            support.sort_by_key(|v| v.0);
            support.dedup_by_key(|v| v.0);
            cells(&mut o, support.iter().map(|v| v.0));
            o.extend(support.iter().map(|v| v.1));
            let mut health = s.health.clone();
            health.sort_by_key(|v| v.0);
            health.dedup_by_key(|v| v.0);
            cells(&mut o, health.iter().map(|v| v.0));
            for h in &health {
                o.extend_from_slice(&h.1.to_le_bytes());
            }
            let mut fluids = s.fluids.clone();
            fluids.sort_by_key(|v| v.0);
            fluids.dedup_by_key(|v| v.0);
            cells(&mut o, fluids.iter().map(|v| v.0));
            for f in &fluids {
                varint(&mut o, u64::from(f.1));
                o.push(f.2);
            }
            let mut marks = s.marks.clone();
            marks.sort_unstable();
            marks.dedup();
            cells(&mut o, marks.iter().copied());
        }
        bytes(&mut o, self.states.as_bytes());
        varint(&mut o, self.extras.len() as u64);
        for (k, v) in &self.extras {
            bytes(&mut o, k.as_bytes());
            bytes(&mut o, v);
        }
        o
    }

    pub fn decode(b: &[u8]) -> Result<Self> {
        let mut r = Reader { b, at: 0 };
        let v = r.u8()?;
        if v != VERSION {
            bail!("column record version {v}");
        }
        let blocks = Palette::from_keys(r.strings()?);
        let fluids = Palette::from_keys(r.strings()?);
        let mut sections = BTreeMap::new();
        for _ in 0..r.varint()? {
            let cy = unzigzag(r.varint()?);
            let mut s = Section::default();
            let ids = match r.u8()? {
                0 => r.cells()?,
                1 => {
                    let mask = r.take(CELLS / 8)?;
                    (0..CELLS)
                        .filter(|&i| mask[i >> 3] & (1 << (i & 7)) != 0)
                        .map(|i| i as u16)
                        .collect()
                }
                m => bail!("section block mode {m}"),
            };
            for cell in ids {
                let v = r.varint()?;
                let p = (v >> 1) as u32;
                let (rot, filler) = if v & 1 != 0 {
                    (unzigzag(r.varint()?), unzigzag(r.varint()?))
                } else {
                    (0, 0)
                };
                if blocks.key(p).is_none() {
                    bail!("block {p} outside the palette");
                }
                s.blocks.push((cell, p, rot, filler));
            }
            for cell in r.cells()? {
                s.support.push((cell, 0));
            }
            for v in &mut s.support {
                v.1 = r.u8()?;
            }
            for cell in r.cells()? {
                let h = r.take(4)?;
                s.health
                    .push((cell, f32::from_le_bytes([h[0], h[1], h[2], h[3]])));
            }
            for cell in r.cells()? {
                let f = r.varint()? as u32;
                if fluids.key(f).is_none() {
                    bail!("fluid {f} outside the palette");
                }
                s.fluids.push((cell, f, r.u8()?));
            }
            s.marks = r.cells()?;
            sections.insert(cy, s);
        }
        let states = String::from_utf8(r.bytes()?.to_vec()).context("block state text")?;
        let mut extras = BTreeMap::new();
        for _ in 0..r.varint()? {
            let k = String::from_utf8(r.bytes()?.to_vec()).context("extra name")?;
            extras.insert(k, r.bytes()?.to_vec());
        }
        if r.at != b.len() {
            bail!("{} bytes after the column record", b.len() - r.at);
        }
        Ok(Self {
            blocks,
            fluids,
            sections,
            states,
            extras,
        })
    }
}

fn varint(o: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        o.push(v as u8 | 0x80);
        v >>= 7;
    }
    o.push(v as u8);
}

fn zigzag(v: i32) -> u64 {
    u64::from(((v << 1) ^ (v >> 31)) as u32)
}

fn unzigzag(v: u64) -> i32 {
    let v = v as u32;
    ((v >> 1) as i32) ^ -((v & 1) as i32)
}

fn bytes(o: &mut Vec<u8>, b: &[u8]) {
    varint(o, b.len() as u64);
    o.extend_from_slice(b);
}

fn strings(o: &mut Vec<u8>, s: &[String]) {
    varint(o, s.len() as u64);
    for k in s {
        bytes(o, k.as_bytes());
    }
}

/// Sorted cells as their count and the steps between them.
fn cells(o: &mut Vec<u8>, c: impl ExactSizeIterator<Item = u16>) {
    varint(o, c.len() as u64);
    let mut last = 0u16;
    for (i, cell) in c.enumerate() {
        varint(o, u64::from(if i == 0 { cell } else { cell - last - 1 }));
        last = cell;
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.b.len());
        let Some(end) = end else {
            bail!("column record cut short");
        };
        let s = &self.b[self.at..end];
        self.at = end;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn varint(&mut self) -> Result<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.u8()?;
            v |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Ok(v);
            }
        }
        bail!("varint too long")
    }

    fn bytes(&mut self) -> Result<&'a [u8]> {
        let n = self.varint()?;
        self.take(usize::try_from(n)?)
    }

    fn strings(&mut self) -> Result<Vec<String>> {
        let n = self.varint()?;
        let mut v = Vec::new();
        for _ in 0..n {
            v.push(String::from_utf8(self.bytes()?.to_vec()).context("palette key")?);
        }
        Ok(v)
    }

    fn cells(&mut self) -> Result<Vec<u16>> {
        let n = self.varint()?;
        if n > CELLS as u64 {
            bail!("{n} cells in a section");
        }
        let mut v = Vec::with_capacity(n as usize);
        let mut next = 0u64;
        for _ in 0..n {
            let c = next + self.varint()?;
            if c >= CELLS as u64 {
                bail!("cell {c} outside its section");
            }
            v.push(c as u16);
            next = c + 1;
        }
        Ok(v)
    }
}

/// The region file of a column and the column's slot in it.
fn region_of((cx, cz): Col) -> ((i32, i32), u16) {
    let (rx, rz) = (cx.div_euclid(REGION), cz.div_euclid(REGION));
    let slot = cz.rem_euclid(REGION) * REGION + cx.rem_euclid(REGION);
    ((rx, rz), slot as u16)
}

/// A record as a region file holds it: compressed or not, and its bytes.
type Stored = (bool, Vec<u8>);

/// One entry of a region's index.
struct Entry {
    slot: u16,
    compressed: bool,
    offset: u32,
    len: u32,
    crc: u32,
}

fn read_index(f: &mut (impl Read + Seek)) -> Result<Vec<Entry>> {
    let mut head = [0u8; 12];
    f.read_exact(&mut head).context("region header")?;
    if &head[..8] != MAGIC {
        bail!("not a region file");
    }
    let n = u32::from_le_bytes([head[8], head[9], head[10], head[11]]) as usize;
    if n > (REGION * REGION) as usize {
        bail!("{n} columns in a region");
    }
    let mut index = vec![0u8; n * ENTRY];
    f.read_exact(&mut index).context("region index")?;
    Ok(index
        .chunks(ENTRY)
        .map(|e| Entry {
            slot: u16::from_le_bytes([e[0], e[1]]),
            compressed: e[2] & 1 != 0,
            offset: u32::from_le_bytes([e[3], e[4], e[5], e[6]]),
            len: u32::from_le_bytes([e[7], e[8], e[9], e[10]]),
            crc: u32::from_le_bytes([e[11], e[12], e[13], e[14]]),
        })
        .collect())
}

fn read_entry(f: &mut (impl Read + Seek), e: &Entry) -> Result<Stored> {
    f.seek(SeekFrom::Start(u64::from(e.offset)))?;
    let mut b = vec![0u8; e.len as usize];
    f.read_exact(&mut b).context("column record")?;
    if crc32fast::hash(&b) != e.crc {
        bail!("column record damaged (checksum)");
    }
    Ok((e.compressed, b))
}

fn unpack((compressed, b): Stored) -> Result<Vec<u8>> {
    if compressed {
        Ok(zstd::stream::decode_all(&b[..])?)
    } else {
        Ok(b)
    }
}

/// Every record of a region file, by slot.
fn read_region(path: &Path) -> Result<BTreeMap<u16, Stored>> {
    let mut f = std::fs::File::open(path)?;
    let index = read_index(&mut f)?;
    let mut all = BTreeMap::new();
    for e in &index {
        all.insert(e.slot, read_entry(&mut f, e)?);
    }
    Ok(all)
}

/// A region file's bytes.
fn region_bytes(records: &BTreeMap<u16, Stored>) -> Vec<u8> {
    let mut o = Vec::new();
    o.extend_from_slice(MAGIC);
    o.extend_from_slice(&(records.len() as u32).to_le_bytes());
    let mut offset = 12 + records.len() * ENTRY;
    for (&slot, (compressed, b)) in records {
        o.extend_from_slice(&slot.to_le_bytes());
        o.push(u8::from(*compressed));
        o.extend_from_slice(&(offset as u32).to_le_bytes());
        o.extend_from_slice(&(b.len() as u32).to_le_bytes());
        o.extend_from_slice(&crc32fast::hash(b).to_le_bytes());
        offset += b.len();
    }
    for (_, b) in records.values() {
        o.extend_from_slice(b);
    }
    o
}

/// The temporary file a region is written to before it replaces the old one.
fn temp_of(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".tmp");
    path.with_file_name(name)
}

/// Writes a file so that a crash leaves either the old file or the new
/// one: the bytes go to a temporary file, which is flushed to disk, then
/// renamed over the old file. `rename` false stops before the rename (a
/// server killed mid-save, for the tests).
fn write_atomic(path: &Path, data: &[u8], rename: bool) -> Result<()> {
    let tmp = temp_of(path);
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    if !rename {
        return Ok(());
    }
    std::fs::rename(&tmp, path)?;
    // The rename itself on disk (not possible everywhere).
    if let Some(dir) = path.parent()
        && let Ok(d) = std::fs::File::open(dir)
    {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Records waiting to be written: the record (decompressed), or `None`
/// for a column that has nothing to keep any more.
type Pending = HashMap<Col, Option<Arc<Vec<u8>>>>;

/// The region files of a world. Records are queued with [`Store::put`] and
/// written in the background (or at once with [`Store::flush`]); reads see
/// queued records first.
pub struct Store {
    dir: PathBuf,
    pending: Mutex<Pending>,
    wake: Condvar,
    /// One writer at a time.
    io: Mutex<()>,
}

impl Store {
    /// Opens (or makes) the store in `dir`, removes what a save killed
    /// midway left (temporary files) and starts its writer thread.
    pub fn open(dir: &Path) -> Result<Arc<Self>> {
        let s = Arc::new(Self::open_quiet(dir)?);
        let weak = Arc::downgrade(&s);
        std::thread::Builder::new()
            .name("chunk-store".into())
            .spawn(move || writer(weak))?;
        Ok(s)
    }

    /// The store without a writer thread: records are written by
    /// [`Store::flush`] only.
    pub fn open_quiet(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
        for e in std::fs::read_dir(dir)?.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "tmp") {
                tracing::warn!("{}: left by a save that did not finish", p.display());
                let _ = std::fs::remove_file(&p);
            }
        }
        Ok(Self {
            dir: dir.to_path_buf(),
            pending: Mutex::default(),
            wake: Condvar::new(),
            io: Mutex::default(),
        })
    }

    fn path(&self, (rx, rz): (i32, i32)) -> PathBuf {
        self.dir.join(format!("r.{rx}.{rz}.bin"))
    }

    /// A column's record (decompressed), queued or written.
    pub fn get(&self, col: Col) -> Result<Option<Vec<u8>>> {
        if let Some(p) = self.pending.lock().unwrap().get(&col) {
            return Ok(p.as_ref().map(|b| b.to_vec()));
        }
        let (region, slot) = region_of(col);
        let path = self.path(region);
        let mut f = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| path.display().to_string()),
        };
        let index = read_index(&mut f).with_context(|| path.display().to_string())?;
        let Some(e) = index.iter().find(|e| e.slot == slot) else {
            return Ok(None);
        };
        let stored = read_entry(&mut f, e).with_context(|| path.display().to_string())?;
        Ok(Some(unpack(stored)?))
    }

    /// A column's record, decoded.
    #[cfg(test)]
    pub fn load(&self, col: Col) -> Result<Option<Column>> {
        self.get(col)?.map(|b| Column::decode(&b)).transpose()
    }

    /// Queues a column's record (`None`: nothing to keep) for the writer.
    pub fn put(&self, col: Col, record: Option<Vec<u8>>) {
        self.pending
            .lock()
            .unwrap()
            .insert(col, record.map(Arc::new));
        self.wake.notify_one();
    }

    /// Records waiting to be written.
    #[cfg(test)]
    pub fn queued(&self) -> usize {
        self.pending.lock().unwrap().len()
    }

    /// Writes every queued record now, one region file at a time. A
    /// region that cannot be written keeps its records queued.
    pub fn flush(&self) -> Result<()> {
        self.flush_with(true)
    }

    fn flush_with(&self, rename: bool) -> Result<()> {
        let _io = self.io.lock().unwrap();
        let snapshot: Vec<(Col, Option<Arc<Vec<u8>>>)> = self
            .pending
            .lock()
            .unwrap()
            .iter()
            .map(|(k, v)| (*k, v.clone()))
            .collect();
        let mut by_region: BTreeMap<(i32, i32), Vec<(u16, &Option<Arc<Vec<u8>>>)>> =
            BTreeMap::new();
        for (col, rec) in &snapshot {
            let (region, slot) = region_of(*col);
            by_region.entry(region).or_default().push((slot, rec));
        }
        let mut failed = None;
        let mut done = Vec::new();
        for (region, recs) in by_region {
            let path = self.path(region);
            let r = (|| -> Result<()> {
                let mut all = match read_region(&path) {
                    Ok(all) => all,
                    Err(e)
                        if e.downcast_ref::<std::io::Error>()
                            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
                    {
                        BTreeMap::new()
                    }
                    Err(e) => {
                        // Kept aside, never written over.
                        let aside = path.with_extension(format!(
                            "bin.damaged-{}",
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map_or(0, |d| d.as_secs())
                        ));
                        tracing::error!("{}: {e:#}; kept as {}", path.display(), aside.display());
                        std::fs::rename(&path, &aside)?;
                        BTreeMap::new()
                    }
                };
                for (slot, rec) in recs {
                    match rec {
                        Some(raw) => {
                            all.insert(slot, pack(raw));
                        }
                        None => {
                            all.remove(&slot);
                        }
                    }
                }
                if all.is_empty() {
                    match std::fs::remove_file(&path) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e)?,
                        _ => {}
                    }
                } else {
                    write_atomic(&path, &region_bytes(&all), rename)?;
                }
                Ok(())
            })();
            match r {
                Ok(()) => done.push(region),
                Err(e) => {
                    tracing::warn!("saving {} failed: {e:#}", path.display());
                    failed.get_or_insert(e);
                }
            }
        }
        if rename {
            let mut p = self.pending.lock().unwrap();
            for (col, rec) in snapshot {
                if !done.contains(&region_of(col).0) {
                    continue;
                }
                // Only when nothing newer was queued meanwhile.
                let same = match (p.get(&col), &rec) {
                    (Some(Some(a)), Some(b)) => Arc::ptr_eq(a, b),
                    (Some(None), None) => true,
                    _ => false,
                };
                if same {
                    p.remove(&col);
                }
            }
        }
        match failed {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Every column the region files hold (in no order).
    #[cfg(test)]
    pub fn columns(&self) -> Result<Vec<Col>> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(&self.dir)?.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            let Some(rest) = name.strip_prefix("r.").and_then(|r| r.strip_suffix(".bin")) else {
                continue;
            };
            let Some((rx, rz)) = rest.split_once('.') else {
                continue;
            };
            let (Ok(rx), Ok(rz)) = (rx.parse::<i32>(), rz.parse::<i32>()) else {
                continue;
            };
            let mut f = std::fs::File::open(e.path())?;
            for en in read_index(&mut f)? {
                let s = i32::from(en.slot);
                out.push((rx * REGION + s % REGION, rz * REGION + s / REGION));
            }
        }
        Ok(out)
    }
}

/// A record as stored: compressed when long enough and smaller for it.
fn pack(raw: &[u8]) -> Stored {
    if raw.len() >= COMPRESS_FROM
        && let Ok(c) = zstd::bulk::compress(raw, 3)
        && c.len() < raw.len()
    {
        return (true, c);
    }
    (false, raw.to_vec())
}

/// The writer thread: waits for queued records, lets a burst of them
/// gather (a player's step unloads several columns), writes them.
fn writer(store: std::sync::Weak<Store>) {
    loop {
        {
            let Some(s) = store.upgrade() else { return };
            let p = s.pending.lock().unwrap();
            let (p, _) = s
                .wake
                .wait_timeout_while(p, std::time::Duration::from_secs(1), |p| p.is_empty())
                .unwrap();
            if p.is_empty() {
                continue;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        let Some(s) = store.upgrade() else { return };
        if s.flush().is_err() {
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aerie-chunks-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn sample(n: u16) -> Column {
        let mut c = Column::default();
        let stone = c.blocks.of("Rock_Stone");
        let air = c.blocks.of("air");
        let water = c.fluids.of("Water_Source");
        let s = c.section(3);
        for i in 0..n {
            s.blocks.push((
                i * 7,
                if i % 2 == 0 { stone } else { air },
                i32::from(i % 4),
                0,
            ));
        }
        s.blocks.push((32767, stone, 0, -1057));
        s.support.push((5, 15));
        s.health.push((14, 0.25));
        s.fluids.push((200, water, 7));
        s.marks.extend([200, 201]);
        c.section(0).marks.push(0);
        c.states = "@ 1 100 2 container 2\nslot 0 Plant_Fruit_Apple 3 0 0\n\n".into();
        c.extras.insert("creatures".into(), b"sheep 1 2 3".to_vec());
        c
    }

    #[test]
    fn a_record_comes_back_as_it_was() {
        for n in [0, 1, 40, 4000] {
            let c = sample(n);
            let b = c.encode();
            assert_eq!(Column::decode(&b).unwrap(), c, "{n} cells");
        }
        assert!(Column::default().is_empty());
        assert!(Column::decode(&[VERSION]).is_err());
    }

    #[test]
    fn a_full_section_is_kept_as_a_mask() {
        let mut c = Column::default();
        let stone = c.blocks.of("Rock_Stone");
        let s = c.section(0);
        for i in 0..CELLS as u16 {
            s.blocks.push((i, stone, 0, 0));
        }
        let b = c.encode();
        // The mask and one byte a cell, not a list of steps on top.
        assert!(b.len() < CELLS / 8 + CELLS + 64, "{}", b.len());
        assert_eq!(Column::decode(&b).unwrap(), c);
    }

    #[test]
    fn damaged_records_are_refused() {
        let b = sample(10).encode();
        assert!(Column::decode(&b[..b.len() - 1]).is_err());
        let mut more = b.clone();
        more.push(0);
        assert!(Column::decode(&more).is_err());
    }

    #[test]
    fn columns_round_trip_through_region_files() {
        let dir = temp("round");
        let s = Store::open_quiet(&dir).unwrap();
        let cols = [(0, 0), (31, 31), (-1, 0), (32, 5), (-33, -70)];
        for (i, &c) in cols.iter().enumerate() {
            s.put(c, Some(sample(i as u16 * 50).encode()));
        }
        // Queued records are read before they are written.
        assert_eq!(s.load((32, 5)).unwrap(), Some(sample(150)));
        s.flush().unwrap();
        assert_eq!(s.queued(), 0);
        let again = Store::open_quiet(&dir).unwrap();
        for (i, &c) in cols.iter().enumerate() {
            assert_eq!(again.load(c).unwrap(), Some(sample(i as u16 * 50)), "{c:?}");
        }
        assert_eq!(again.load((1, 0)).unwrap(), None);
        let mut listed = again.columns().unwrap();
        listed.sort();
        let mut want = cols.to_vec();
        want.sort();
        assert_eq!(listed, want);
        // A column with nothing left goes; an empty region file goes.
        again.put((-33, -70), None);
        again.put((31, 31), Some(sample(1).encode()));
        again.flush().unwrap();
        assert_eq!(again.load((-33, -70)).unwrap(), None);
        assert_eq!(again.load((0, 0)).unwrap(), Some(sample(0)));
        assert_eq!(again.load((31, 31)).unwrap(), Some(sample(1)));
        assert!(!dir.join("r.-2.-3.bin").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_killed_save_loses_only_that_save() {
        let dir = temp("killed");
        let s = Store::open_quiet(&dir).unwrap();
        s.put((3, 4), Some(sample(10).encode()));
        s.put((5, 4), Some(sample(20).encode()));
        s.flush().unwrap();
        // The next save is killed after writing its temporary file,
        // before the rename.
        s.put((3, 4), Some(sample(99).encode()));
        s.put((5, 4), None);
        s.flush_with(false).unwrap();
        assert!(dir.join("r.0.0.bin.tmp").exists());
        drop(s);
        // A half-written temporary file too.
        std::fs::write(dir.join("r.0.0.bin.tmp"), b"AERIECR1\x05\0").unwrap();
        let again = Store::open_quiet(&dir).unwrap();
        assert!(!dir.join("r.0.0.bin.tmp").exists());
        assert_eq!(again.load((3, 4)).unwrap(), Some(sample(10)));
        assert_eq!(again.load((5, 4)).unwrap(), Some(sample(20)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_region_is_kept_aside() {
        let dir = temp("damaged");
        let s = Store::open_quiet(&dir).unwrap();
        s.put((0, 0), Some(sample(10).encode()));
        s.flush().unwrap();
        let path = dir.join("r.0.0.bin");
        let mut b = std::fs::read(&path).unwrap();
        let last = b.len() - 1;
        b[last] ^= 0xff;
        std::fs::write(&path, &b).unwrap();
        assert!(s.load((0, 0)).is_err());
        s.put((1, 0), Some(sample(1).encode()));
        s.flush().unwrap();
        assert_eq!(s.load((1, 0)).unwrap(), Some(sample(1)));
        let aside = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("damaged"))
            .count();
        assert_eq!(aside, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_writer_thread_writes_queued_records() {
        let dir = temp("writer");
        let s = Store::open(&dir).unwrap();
        s.put((7, 7), Some(sample(5).encode()));
        let t = std::time::Instant::now();
        while s.queued() > 0 && t.elapsed() < std::time::Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(s.queued(), 0);
        let again = Store::open_quiet(&dir).unwrap();
        assert_eq!(again.load((7, 7)).unwrap(), Some(sample(5)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
