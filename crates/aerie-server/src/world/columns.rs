//! The world's changes by column (spec 49). A column's changes come into
//! memory from the chunk store (`crate::chunkstore`) when a player is sent
//! the column, or when the world touches it; they are written back at the
//! periodic save and at shutdown, and leave memory when no player has the
//! column any more. Memory holds only what is near players.
//!
//! The world keeps its changes in maps by block position (`placed`,
//! `support`, `health`, the block state, the fluids); this module builds a
//! column's record from them and puts a record back into them.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};

use anyhow::Result;

use super::{Hub, Inner, block_of, section_of};
use crate::chunkstore::Column;

pub(super) use crate::chunkstore::Col;

/// Ticks a column no player has stays in memory before it is written and
/// dropped (10 s), when no unload told of it (a player left, the world
/// touched a column nobody has).
const IDLE_TICKS: u64 = 300;

/// The files of a world saved before the chunk store, moved into it at
/// the first start and then renamed (`.migrated`).
const TEXT_SAVE: [&str; 4] = ["blocks.txt", "block-state.txt", "support.txt", "fluids.txt"];

/// A system that keeps data of its own with columns (creatures, spawn
/// markers). `save` gives the column's data when the column is written
/// (`leaving`: the column then leaves memory, and the system should let
/// go of what it holds there); `load` takes the data back when the column
/// comes back. Data whose name has no keeper is kept as it is.
pub(super) struct Keeper {
    pub name: &'static str,
    pub save: fn(&Hub, &mut Inner, Col, bool) -> Option<Vec<u8>>,
    pub load: fn(&Hub, &mut Inner, Col, &[u8]),
}

/// The systems that keep data with columns.
pub(super) const KEEPERS: &[Keeper] = &[Keeper {
    name: super::living::KEEPER,
    save: super::living::save,
    load: super::living::load,
}];

/// Which columns' changes are in memory.
#[derive(Default)]
pub(super) struct Columns {
    /// Loaded columns, with the tick some player last had each.
    loaded: HashMap<Col, u64>,
    /// The hash of each loaded column's record as last read or written.
    written: HashMap<Col, u64>,
    /// Data other systems keep with loaded columns, by name.
    extras: HashMap<Col, BTreeMap<String, Vec<u8>>>,
}

fn col_of(x: i32, z: i32) -> Col {
    (x.div_euclid(32), z.div_euclid(32))
}

/// A record's hash; 0 for no record.
fn hash(b: &Option<Vec<u8>>) -> u64 {
    match b {
        None => 0,
        Some(b) => {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            b.hash(&mut h);
            h.finish() | 1
        }
    }
}

impl Hub {
    /// Brings a column's changes into memory from the store, when they
    /// are not there yet. What memory already holds for the column wins.
    pub(super) fn ensure_column(&self, g: &mut Inner, col: Col) {
        let Some(store) = &self.store else { return };
        if g.cols.loaded.contains_key(&col) {
            return;
        }
        g.cols.loaded.insert(col, g.tick);
        let raw = match store.get(col) {
            Ok(r) => r,
            Err(e) => {
                tracing::error!("reading column {col:?}: {e:#}");
                None
            }
        };
        g.cols.written.insert(col, hash(&raw));
        let Some(raw) = raw else { return };
        tracing::debug!("column {col:?} read from the store ({} bytes)", raw.len());
        match Column::decode(&raw) {
            Ok(c) => self.apply_column(g, col, c),
            Err(e) => tracing::error!("reading column {col:?}: {e:#}"),
        }
    }

    /// Brings columns' changes into memory (a player is about to be sent
    /// them).
    pub fn load_columns(&self, cols: &[Col]) {
        let mut g = self.inner.lock().unwrap();
        for &c in cols {
            self.ensure_column(&mut g, c);
        }
    }

    /// Data a system keeps with a column (see [`Keeper`]); the column's
    /// changes are read in when they are not in memory.
    #[allow(dead_code)] // For creatures and spawn markers.
    pub fn column_extra(&self, col: Col, name: &str) -> Option<Vec<u8>> {
        let mut g = self.inner.lock().unwrap();
        self.ensure_column(&mut g, col);
        g.cols.extras.get(&col)?.get(name).cloned()
    }

    /// Sets (or with `None` drops) data a system keeps with a column. It
    /// is written with the column's changes.
    #[allow(dead_code)] // For creatures and spawn markers.
    pub fn set_column_extra(&self, col: Col, name: &str, data: Option<Vec<u8>>) {
        let mut g = self.inner.lock().unwrap();
        self.ensure_column(&mut g, col);
        let e = g.cols.extras.entry(col).or_default();
        match data {
            Some(d) => {
                e.insert(name.to_owned(), d);
            }
            None => {
                e.remove(name);
            }
        }
    }

    /// Puts a column's record into the world's maps (where they hold
    /// nothing for the cell yet).
    fn apply_column(&self, g: &mut Inner, col: Col, c: Column) {
        let ids: Vec<Option<i32>> = c
            .blocks
            .keys
            .iter()
            .map(|k| {
                if k == "air" {
                    Some(0)
                } else {
                    self.blocks.get(&k.to_lowercase()).copied()
                }
            })
            .collect();
        let fluids: Vec<Option<i32>> = c
            .fluids
            .keys
            .iter()
            .map(|k| {
                if k == "Empty" {
                    Some(0)
                } else {
                    self.fluid_book.id(k)
                }
            })
            .collect();
        let now = std::time::Instant::now();
        let mut unknown = 0;
        let mut top = None;
        for (cy, s) in c.sections {
            let sec = (col.0, cy, col.1);
            for (cell, p, rot, filler) in s.blocks {
                let Some(id) = ids[p as usize] else {
                    unknown += 1;
                    continue;
                };
                let at = block_of(sec, i32::from(cell));
                top = top.max(Some(cy));
                if g.placed.contains_key(&at) {
                    continue;
                }
                g.placed.insert(at, id);
                if rot != 0 {
                    g.rotations.insert(at, rot);
                }
                if filler != 0 {
                    g.fillers.insert(at, filler);
                }
            }
            for (cell, v) in s.support {
                g.support.entry(block_of(sec, i32::from(cell))).or_insert(v);
            }
            for (cell, h) in s.health {
                g.health
                    .entry(block_of(sec, i32::from(cell)))
                    .or_insert((h, now));
            }
            for (cell, f, level) in s.fluids {
                if let Some(f) = fluids[f as usize] {
                    g.fluid.restore(sec, cell, crate::fluids::normal(f, level));
                }
            }
            for cell in s.marks {
                g.ticking.insert((sec, i32::from(cell)));
            }
        }
        if unknown > 0 {
            tracing::warn!("column {col:?}: {unknown} changed blocks of unknown types left out");
        }
        // Changed blocks shade what is below them: those sections' light
        // is worked out from their blocks (spec 37), and the column's
        // highest blocks are looked for again.
        if let Some(top) = top {
            for cy in 0..=top {
                g.lit.mark(col.0, cy, col.1);
            }
            g.tops.retain(|&(x, z), _| col_of(x, z) != col);
        }
        if !c.states.is_empty() {
            self.read_states(g, &c.states);
        }
        for (name, data) in c.extras {
            match KEEPERS.iter().find(|k| k.name == name) {
                Some(k) => (k.load)(self, g, col, &data),
                None => {
                    g.cols
                        .extras
                        .entry(col)
                        .or_default()
                        .entry(name)
                        .or_insert(data);
                }
            }
        }
    }

    /// The records of the columns in `cols` (of every column with
    /// something in memory when `None`), from the world's maps. `keepers`:
    /// the systems of [`KEEPERS`] give their data too.
    fn column_records(
        &self,
        g: &mut Inner,
        cols: Option<&HashSet<Col>>,
        keepers: bool,
        leaving: bool,
    ) -> HashMap<Col, Column> {
        let want = |c: &Col| cols.is_none_or(|s| s.contains(c));
        let mut out: HashMap<Col, Column> = HashMap::new();
        if keepers && !KEEPERS.is_empty() {
            let list: Vec<Col> = match cols {
                Some(s) => s.iter().copied().collect(),
                None => g.cols.loaded.keys().copied().collect(),
            };
            for k in KEEPERS {
                for &c in &list {
                    if let Some(d) = (k.save)(self, g, c, leaving) {
                        out.entry(c).or_default().extras.insert(k.name.into(), d);
                    }
                }
            }
        }
        let g = &*g;
        for (&(x, y, z), &id) in &g.placed {
            let c = col_of(x, z);
            if !want(&c) {
                continue;
            }
            let key = if id == 0 {
                "air"
            } else {
                match self.keys_by_id.get(&id) {
                    Some(k) => k.as_str(),
                    None => continue,
                }
            };
            let r = out.entry(c).or_default();
            let p = r.blocks.of(key);
            let (sec, i) = section_of(x, y, z);
            let at = (x, y, z);
            r.section(sec.1).blocks.push((
                i as u16,
                p,
                g.rotations.get(&at).copied().unwrap_or(0),
                g.fillers.get(&at).copied().unwrap_or(0),
            ));
        }
        for (&(x, y, z), &v) in &g.support {
            let c = col_of(x, z);
            if v == 0 || !want(&c) {
                continue;
            }
            let (sec, i) = section_of(x, y, z);
            out.entry(c)
                .or_default()
                .section(sec.1)
                .support
                .push((i as u16, v));
        }
        for (&(x, y, z), &(h, _)) in &g.health {
            let c = col_of(x, z);
            if !want(&c) {
                continue;
            }
            let (sec, i) = section_of(x, y, z);
            out.entry(c)
                .or_default()
                .section(sec.1)
                .health
                .push((i as u16, h));
        }
        for (sec, i, (f, level)) in g.fluid.cells() {
            let c = (sec.0, sec.2);
            if !want(&c) {
                continue;
            }
            let key = if f == 0 {
                "Empty"
            } else {
                match self.fluid_book.kind(f) {
                    Some(k) => k.key.as_str(),
                    None => continue,
                }
            };
            let r = out.entry(c).or_default();
            let p = r.fluids.of(key);
            r.section(sec.1).fluids.push((i, p, level));
        }
        for (sec, i) in g.ticking.iter().copied().chain(g.fluid.marks()) {
            let c = (sec.0, sec.2);
            if want(&c) {
                out.entry(c)
                    .or_default()
                    .section(sec.1)
                    .marks
                    .push(i as u16);
            }
        }
        for (c, text) in self.states_by_column(g, |c| want(&c)) {
            out.entry(c).or_default().states = text;
        }
        for (&c, extras) in &g.cols.extras {
            if want(&c) {
                let r = out.entry(c).or_default();
                for (k, v) in extras {
                    r.extras.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
        }
        out
    }

    /// Writes the records that changed of the columns in `cols` (of every
    /// loaded column when `None`). A column with changes in memory that
    /// was never read in (the world touched it without loading it) is
    /// read in first, under what memory holds, so its stored record is
    /// not lost.
    fn write_columns(&self, g: &mut Inner, cols: Option<&HashSet<Col>>, leaving: bool) {
        let Some(store) = self.store.clone() else {
            return;
        };
        let mut recs = self.column_records(g, cols, true, leaving);
        let strays: HashSet<Col> = recs
            .keys()
            .filter(|c| !g.cols.loaded.contains_key(c))
            .copied()
            .collect();
        if !strays.is_empty() {
            for &c in &strays {
                self.ensure_column(g, c);
            }
            for (c, mut r) in self.column_records(g, Some(&strays), false, leaving) {
                if let Some(first) = recs.remove(&c) {
                    for (k, v) in first.extras {
                        r.extras.insert(k, v);
                    }
                }
                recs.insert(c, r);
            }
        }
        let targets: Vec<Col> = match cols {
            Some(s) => s.iter().copied().collect(),
            None => g.cols.loaded.keys().copied().collect(),
        };
        for c in targets {
            let bytes = recs
                .remove(&c)
                .filter(|r| !r.is_empty())
                .map(|r| r.encode());
            let h = hash(&bytes);
            if g.cols.written.get(&c).copied().unwrap_or(0) != h {
                store.put(c, bytes);
                g.cols.written.insert(c, h);
            }
        }
    }

    /// Writes these columns' changes and drops them from memory (no
    /// player has them any more).
    pub(super) fn unload_columns(&self, g: &mut Inner, cols: &HashSet<Col>) {
        if self.store.is_none() || cols.is_empty() {
            return;
        }
        self.write_columns(g, Some(cols), true);
        self.forget_columns(g, cols);
        tracing::debug!(
            "{} columns left memory, {} loaded",
            cols.len(),
            g.cols.loaded.len()
        );
    }

    /// The periodic save (and the one at shutdown): every loaded column
    /// whose record changed is written; columns no player had for
    /// [`IDLE_TICKS`] leave memory.
    pub(super) fn save_columns(&self, g: &mut Inner) {
        if self.store.is_none() {
            return;
        }
        let held: HashSet<Col> = g
            .players
            .values()
            .flat_map(|e| e.columns.iter().copied())
            .collect();
        let tick = g.tick;
        for (c, t) in g.cols.loaded.iter_mut() {
            if held.contains(c) {
                *t = tick;
            }
        }
        self.write_columns(g, None, false);
        let idle: HashSet<Col> = g
            .cols
            .loaded
            .iter()
            .filter(|&(_, &t)| tick.saturating_sub(t) >= IDLE_TICKS)
            .map(|(c, _)| *c)
            .collect();
        self.unload_columns(g, &idle);
    }

    /// Drops what memory holds of these columns.
    fn forget_columns(&self, g: &mut Inner, cols: &HashSet<Col>) {
        let gone = |x: i32, z: i32| cols.contains(&col_of(x, z));
        g.placed.retain(|&(x, _, z), _| !gone(x, z));
        g.rotations.retain(|&(x, _, z), _| !gone(x, z));
        g.fillers.retain(|&(x, _, z), _| !gone(x, z));
        g.support.retain(|&(x, _, z), _| !gone(x, z));
        g.health.retain(|&(x, _, z), _| !gone(x, z));
        g.containers.retain(|&(x, _, z), _| !gone(x, z));
        g.benches.retain(|&(x, _, z), _| !gone(x, z));
        g.processing.retain(|&(x, _, z), _| !gone(x, z));
        g.saved_states.retain(|&(x, _, z), _| !gone(x, z));
        g.beds.retain(|&(x, _, z), _| !gone(x, z));
        g.tops.retain(|&(x, z), _| !gone(x, z));
        g.ticking.retain(|(s, _)| !cols.contains(&(s.0, s.2)));
        let touched = &g.touched;
        g.sections
            .retain(|s, _| !cols.contains(&(s.0, s.2)) || touched.contains(s));
        g.lit.forget_columns(cols);
        g.fluid.forget(cols);
        g.living.forget(cols);
        for c in cols {
            g.cols.loaded.remove(c);
            g.cols.written.remove(c);
            g.cols.extras.remove(c);
        }
        // Maps that held many columns give their room back.
        fn shrink<K: Eq + Hash, V>(m: &mut HashMap<K, V>) {
            if m.capacity() > 64 && m.len() < m.capacity() / 4 {
                m.shrink_to(m.len() * 2);
            }
        }
        shrink(&mut g.rotations);
        shrink(&mut g.fillers);
        shrink(&mut g.support);
        shrink(&mut g.health);
        shrink(&mut g.tops);
        shrink(&mut g.sections);
        shrink(&mut g.cols.loaded);
        shrink(&mut g.cols.written);
    }

    /// A world saved before the chunk store (spec 49): its text files are
    /// read whole once, written into the store column by column, then
    /// renamed (`blocks.txt.migrated`, …). Their changes then leave memory
    /// like any column's.
    pub(super) fn migrate_text_save(&self, dir: &std::path::Path) -> Result<()> {
        let Some(store) = self.store.clone() else {
            return Ok(());
        };
        let found: Vec<std::path::PathBuf> = TEXT_SAVE
            .iter()
            .map(|f| dir.join(f))
            .filter(|p| p.exists())
            .collect();
        if found.is_empty() {
            return Ok(());
        }
        let started = std::time::Instant::now();
        let mut g = self.inner.lock().unwrap();
        self.read_blocks_text(&mut g, &dir.join("blocks.txt"));
        if let Ok(text) = std::fs::read_to_string(dir.join("block-state.txt")) {
            self.read_states(&mut g, &text);
        }
        read_support_text(&mut g, &dir.join("support.txt"));
        self.load_fluids(&mut g, dir);
        // What the store already holds for those columns (a move cut
        // short before every file was renamed) fills in under the files.
        let cols: HashSet<Col> = self
            .column_records(&mut g, None, false, true)
            .into_keys()
            .collect();
        for &c in &cols {
            self.ensure_column(&mut g, c);
        }
        let recs = self.column_records(&mut g, Some(&cols), false, true);
        for (c, r) in recs {
            if !r.is_empty() {
                store.put(c, Some(r.encode()));
            }
        }
        store.flush()?;
        self.forget_columns(&mut g, &cols);
        drop(g);
        for p in &found {
            let mut to = p.clone().into_os_string();
            to.push(".migrated");
            std::fs::rename(p, &to)?;
        }
        tracing::info!(
            "moved the world's text save into the chunk store: {} columns in {:?}",
            cols.len(),
            started.elapsed()
        );
        Ok(())
    }

    /// `blocks.txt` of a world saved before the chunk store: one line per
    /// change (`x y z key [rotation [filler]]`, `air` for a removed block);
    /// the last line for a position wins. Blocks are saved by key, since
    /// ids move when the assets change.
    fn read_blocks_text(&self, g: &mut Inner, file: &std::path::Path) {
        let Ok(text) = std::fs::read_to_string(file) else {
            return;
        };
        let mut n = 0;
        for line in text.lines() {
            let w: Vec<&str> = line.split_whitespace().collect();
            let (x, y, z, key, rot, filler) = match w[..] {
                [x, y, z, key] => (x, y, z, key, 0, 0),
                [x, y, z, key, r] => (x, y, z, key, r.parse().unwrap_or(0), 0),
                [x, y, z, key, r, f] => {
                    (x, y, z, key, r.parse().unwrap_or(0), f.parse().unwrap_or(0))
                }
                _ => continue,
            };
            let (Ok(x), Ok(y), Ok(z)) = (x.parse(), y.parse(), z.parse()) else {
                continue;
            };
            let id = if key == "air" {
                Some(0)
            } else {
                self.blocks.get(&key.to_lowercase()).copied()
            };
            if let Some(id) = id {
                g.placed.insert((x, y, z), id);
                if rot != 0 {
                    g.rotations.insert((x, y, z), rot);
                } else {
                    g.rotations.remove(&(x, y, z));
                }
                if filler != 0 {
                    g.fillers.insert((x, y, z), filler);
                } else {
                    g.fillers.remove(&(x, y, z));
                }
                n += 1;
            }
        }
        tracing::info!("read {n} block changes from {}", file.display());
    }
}

/// `support.txt` of a world saved before the chunk store: `x y z value`,
/// the last line for a position wins.
fn read_support_text(g: &mut Inner, file: &std::path::Path) {
    let Ok(text) = std::fs::read_to_string(file) else {
        return;
    };
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        if let [x, y, z, v] = w[..]
            && let (Ok(x), Ok(y), Ok(z), Ok(v)) = (x.parse(), y.parse(), z.parse(), v.parse::<u8>())
        {
            if v == 0 {
                g.support.remove(&(x, y, z));
            } else {
                g.support.insert((x, y, z), v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("aerie-cols-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn hub(dir: &std::path::Path) -> Hub {
        let blocks = HashMap::from([
            ("rock_stone".to_owned(), 7),
            ("furniture_crude_chest_small".to_owned(), 9),
        ]);
        let names = vec![
            "Rock_Stone".to_owned(),
            "Furniture_Crude_Chest_Small".to_owned(),
        ];
        Hub::with_names(blocks, names)
            .with_world(dir.to_path_buf())
            .unwrap()
    }

    #[test]
    fn changes_survive_unloading_and_a_restart() {
        let dir = temp("restart");
        let h = hub(&dir);
        h.set_block(1, 100, 2, 7).unwrap();
        h.set_block(40, 100, -70, 9).unwrap();
        h.set_block(1000, 10, 1000, 7).unwrap();
        h.set_block(1000, 10, 1000, 0).unwrap();
        {
            let mut g = h.inner.lock().unwrap();
            g.support.insert((1, 100, 2), 15);
            g.health
                .insert((1, 100, 2), (0.5, std::time::Instant::now()));
            let mut slots = vec![None; 4];
            slots[2] = Some(crate::inventory::Stack::new("Plant_Fruit_Apple", 3, 0.0));
            g.containers.insert((40, 100, -70), slots);
        }
        // The chest's column leaves memory: it is written, then read back
        // when it is wanted.
        {
            let mut g = h.inner.lock().unwrap();
            h.unload_columns(&mut g, &HashSet::from([(1, -3)]));
            assert!(!g.placed.contains_key(&(40, 100, -70)));
            assert!(g.containers.is_empty());
            assert!(g.placed.contains_key(&(1, 100, 2)));
        }
        assert_eq!(h.block_at(40, 100, -70), Some(9));
        assert_eq!(h.changes_in(1, 3, -3).len(), 1);
        h.save_all();
        drop(h);
        let again = hub(&dir);
        assert_eq!(again.block_at(1, 100, 2), Some(7));
        assert_eq!(again.block_at(1000, 10, 1000), Some(0));
        assert_eq!(again.block_at(40, 100, -70), Some(9));
        let g = again.inner.lock().unwrap();
        assert_eq!(g.support.get(&(1, 100, 2)), Some(&15));
        assert_eq!(g.health.get(&(1, 100, 2)).map(|h| h.0), Some(0.5));
        let chest = &g.containers[&(40, 100, -70)];
        assert_eq!(chest.len(), 4);
        assert_eq!(
            chest[2].as_ref().map(|s| (s.item.as_str(), s.n)),
            Some(("Plant_Fruit_Apple", 3))
        );
        // The changed sections' light is worked out again.
        assert!(g.lit.contains(0, 3, 0));
        drop(g);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn idle_columns_leave_memory_at_the_save() {
        let dir = temp("idle");
        let h = hub(&dir);
        h.set_block(5, 50, 5, 7).unwrap();
        let mut g = h.inner.lock().unwrap();
        h.save_columns(&mut g);
        assert_eq!(g.cols.loaded.len(), 1);
        g.tick += IDLE_TICKS;
        h.save_columns(&mut g);
        assert!(g.cols.loaded.is_empty());
        assert!(g.placed.is_empty());
        drop(g);
        assert_eq!(h.block_at(5, 50, 5), Some(7));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn data_put_in_a_column_not_read_in_keeps_what_was_stored() {
        let dir = temp("stray");
        let h = hub(&dir);
        h.set_block(3, 30, 3, 7).unwrap();
        h.save_all();
        drop(h);
        let h = hub(&dir);
        {
            // Something writes in the column without reading it in.
            let mut g = h.inner.lock().unwrap();
            g.support.insert((4, 30, 3), 15);
            h.save_columns(&mut g);
        }
        h.save_all();
        drop(h);
        let h = hub(&dir);
        assert_eq!(h.block_at(3, 30, 3), Some(7));
        assert_eq!(h.inner.lock().unwrap().support.get(&(4, 30, 3)), Some(&15));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extras_are_kept_with_their_column() {
        let dir = temp("extras");
        let h = hub(&dir);
        h.set_column_extra((2, 2), "creatures", Some(b"sheep".to_vec()));
        {
            let mut g = h.inner.lock().unwrap();
            h.unload_columns(&mut g, &HashSet::from([(2, 2)]));
            assert!(g.cols.extras.is_empty());
        }
        assert_eq!(h.column_extra((2, 2), "creatures"), Some(b"sheep".to_vec()));
        h.save_all();
        drop(h);
        let h = hub(&dir);
        assert_eq!(h.column_extra((2, 2), "creatures"), Some(b"sheep".to_vec()));
        h.set_column_extra((2, 2), "creatures", None);
        h.save_all();
        drop(h);
        assert!(!dir.join("chunks/r.0.0.bin").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_text_save_is_moved_into_the_store() {
        let dir = temp("migrate");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("blocks.txt"),
            "1 2 3 Rock_Stone\n1 2 3 Rock_Stone 2\n4 5 6 Rock_Stone\n4 5 6 air\n100 60 -100 Furniture_Crude_Chest_Small 1\nbad line\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("block-state.txt"),
            "@ 100 60 -100 container 2\nslot 1 Rock_Stone 5 0 0\n\n",
        )
        .unwrap();
        std::fs::write(dir.join("support.txt"), "1 2 3 15\n").unwrap();
        let h = hub(&dir);
        for f in ["blocks.txt", "block-state.txt", "support.txt"] {
            assert!(!dir.join(f).exists(), "{f}");
            assert!(dir.join(format!("{f}.migrated")).exists(), "{f}");
        }
        // Nothing is in memory until it is wanted.
        assert!(h.inner.lock().unwrap().placed.is_empty());
        assert_eq!(h.block_at(1, 2, 3), Some(7));
        assert_eq!(h.block_at(4, 5, 6), Some(0));
        assert_eq!(h.block_at(100, 60, -100), Some(9));
        {
            let g = h.inner.lock().unwrap();
            assert_eq!(g.rotations.get(&(1, 2, 3)), Some(&2));
            assert_eq!(g.support.get(&(1, 2, 3)), Some(&15));
            assert_eq!(g.containers[&(100, 60, -100)].len(), 2);
        }
        drop(h);
        // The next start reads the store, not the renamed files.
        let h = hub(&dir);
        assert_eq!(h.block_at(100, 60, -100), Some(9));
        drop(h);
        // A move cut short: one file left, the store keeps the rest.
        std::fs::rename(
            dir.join("block-state.txt.migrated"),
            dir.join("block-state.txt"),
        )
        .unwrap();
        let h = hub(&dir);
        assert_eq!(h.block_at(100, 60, -100), Some(9));
        assert_eq!(h.block_at(1, 2, 3), Some(7));
        assert_eq!(
            h.inner.lock().unwrap().containers[&(100, 60, -100)].len(),
            2
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
