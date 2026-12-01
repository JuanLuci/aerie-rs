//! Everything registries share while they are built: the pack, the loaded
//! asset folders, and each registry's key → index map (registries refer to
//! each other by index).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};

use serde_json::Value;

use crate::contained::{self, Contained};
use crate::{Error, Result, pack::Pack, schema, store::Store};

pub struct Ctx {
    pub pack: Pack,
    /// The loaded folders.
    loaded: Mutex<Loaded>,
    /// Contained assets by store path, found once (spec 07).
    contained: std::sync::OnceLock<HashMap<String, Vec<Contained>>>,
    indexes: Mutex<HashMap<String, Arc<HashMap<String, i32>>>>,
    /// Asset tag name → index, in first-seen order unless pinned.
    tags: Mutex<(HashMap<String, i32>, i32)>,
    /// Tag names whose index was pinned.
    pinned_tags: Mutex<HashMap<String, i32>>,
    /// Captured tag lists waiting for `tags::solve` (compare runs).
    pub tag_observations: Mutex<Vec<(Vec<String>, Vec<i32>)>>,
}

impl Ctx {
    pub fn new(pack: Pack) -> Self {
        Self {
            pack,
            loaded: Mutex::default(),
            contained: std::sync::OnceLock::new(),
            indexes: Mutex::default(),
            tags: Mutex::default(),
            pinned_tags: Mutex::default(),
            tag_observations: Mutex::default(),
        }
    }

    /// The assets of `Server/<path>`, loaded once, with the contained assets
    /// of that type (spec 07). A path may end in `|.ext` to load files with
    /// another extension (`Particles|.particlesystem`).
    pub fn store(&self, path: &str) -> Result<Arc<Store>> {
        if let Some(s) = self.loaded.lock().unwrap().get(path, FULL) {
            return Ok(s);
        }
        let base = self.file_store(path)?;
        let extra = self
            .contained()?
            .get(path)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        // Without contained assets the folder is its file store itself.
        let s = if extra.is_empty() {
            base
        } else {
            Arc::new(base.with_contained(extra)?)
        };
        self.loaded.lock().unwrap().keep(path, FULL, &s);
        Ok(s)
    }

    /// A folder's file assets only.
    pub fn file_store(&self, path: &str) -> Result<Arc<Store>> {
        if let Some(s) = self.loaded.lock().unwrap().get(path, FILES) {
            return Ok(s);
        }
        let s = Arc::new(load(&self.pack, path)?);
        self.loaded.lock().unwrap().keep(path, FILES, &s);
        Ok(s)
    }

    /// Every contained asset, by the store path of its type.
    ///
    /// Every asset type is walked, most of which no registry reads: each
    /// type's folder is loaded while it is walked and dropped after (unless
    /// it was already loaded), and loaded again if a registry asks for it.
    /// Reading the files twice costs far less time than holding them all.
    pub fn contained(&self) -> Result<&HashMap<String, Vec<Contained>>> {
        if let Some(c) = self.contained.get() {
            return Ok(c);
        }
        let types: Vec<(String, String)> = schema::get()
            .asset_types()
            .into_iter()
            .filter(|t| t.ext.ends_with(".json") || t.ext.starts_with(".particle"))
            .map(|t| (t.name.to_owned(), t.store_path()))
            .collect();
        // Walked in index order: owners join the official loader's maps
        // in that order.
        let walk_order = |s: &Store| {
            let mut keys: Vec<String> = s.own.keys().cloned().collect();
            keys.sort_by_key(|k| (s.parents.contains_key(k), s.files.get(k).cloned()));
            keys
        };
        let mut d = contained::Discovery::new();
        let mut interactions = HashSet::new();
        for (name, path) in &types {
            let s = self.load_once(path)?;
            d.class(name);
            for k in walk_order(&s) {
                if let Some(v) = s.own.get(&k) {
                    d.know(name, &k, s.parents.get(&k).map(String::as_str), v);
                }
            }
            if name == "Interaction" {
                interactions.extend(s.own.keys().map(|k| k.to_lowercase()));
            }
        }
        for (name, path) in &types {
            let s = self.load_once(path)?;
            for k in walk_order(&s) {
                if let Some(v) = s.own.get(&k) {
                    let p = s.parents.get(&k).map(String::as_str);
                    let f = s.files.get(&k).cloned().unwrap_or_default();
                    d.walk_file(name, &k, p, v, f);
                }
            }
        }
        let paths: HashMap<String, String> = types.into_iter().collect();
        let mut by_path: HashMap<String, Vec<Contained>> = HashMap::new();
        let (mut found, named) = d.finish();
        found.extend(contained::legacy_music(
            &*self.file_store("Audio/AmbienceFX")?,
        ));
        let unknown = contained::unknown_interactions_of(interactions, &found, &named);
        found.extend(unknown);
        for c in found {
            if let Some(p) = paths.get(&c.class) {
                by_path.entry(p.clone()).or_default().push(c);
            }
        }
        Ok(self.contained.get_or_init(|| by_path))
    }

    /// A folder's file assets: the loaded ones, or else loaded without
    /// keeping them.
    fn load_once(&self, path: &str) -> Result<Arc<Store>> {
        if let Some(s) = self.loaded.lock().unwrap().peek(path, FILES) {
            return Ok(s);
        }
        Ok(Arc::new(load(&self.pack, path)?))
    }

    /// Lower-cased key → index for an indexed registry (spec 07, "Indexes").
    pub fn indexes(&self, path: &str, builtin: &[&str]) -> Result<Arc<HashMap<String, i32>>> {
        if let Some(m) = self.indexes.lock().unwrap().get(path) {
            return Ok(m.clone());
        }
        let order = self.store(path)?.index_order(builtin);
        let m: HashMap<String, i32> = order
            .iter()
            .enumerate()
            .map(|(i, k)| (k.to_lowercase(), i as i32))
            .collect();
        let m = Arc::new(m);
        self.indexes.lock().unwrap().insert(path.into(), m.clone());
        Ok(m)
    }

    /// Uses these key → index pairs for a registry instead of computing them.
    /// The compare tool pins the indexes of a capture, because the official
    /// server's own order is not stable between runs (spec 07, "Indexes").
    pub fn pin(&self, path: &str, pairs: impl IntoIterator<Item = (String, i32)>) {
        let m: HashMap<String, i32> = pairs
            .into_iter()
            .map(|(k, i)| (k.to_lowercase(), i))
            .collect();
        self.indexes
            .lock()
            .unwrap()
            .insert(path.into(), Arc::new(m));
    }

    /// Makes every pinned map a one-to-one key ↔ index map over the keys
    /// Aerie computes for that folder. Pins are partial (some assets are
    /// paired with the capture by content, some not at all), so without
    /// this a key without a pin falls back to its position, which can be an
    /// index another key was pinned to: the client refuses a registry with a
    /// duplicate key. Call once every pin is in.
    pub fn complete_pins(&self) {
        let paths: Vec<String> = self.indexes.lock().unwrap().keys().cloned().collect();
        for path in paths {
            // Pins that are not a folder's indexes (block group ids) stay.
            let Ok(store) = self.store(&path) else {
                continue;
            };
            let order = store.index_order(&[]);
            let pinned = self.indexes.lock().unwrap()[&path].clone();
            let done = complete(&order, &pinned);
            self.indexes.lock().unwrap().insert(path, Arc::new(done));
        }
    }

    /// Keys of an indexed registry in index order: the pinned order when one
    /// was pinned, else the computed one (spec 07, "Indexes").
    pub fn order(&self, path: &str, builtin: &[&str]) -> Result<Vec<String>> {
        let store = self.store(path)?;
        let computed = store.index_order(builtin);
        let idx = self.indexes(path, builtin)?;
        let mut keyed: Vec<(i32, String)> = computed
            .into_iter()
            .map(|k| (idx.get(&k.to_lowercase()).copied().unwrap_or(i32::MAX), k))
            .collect();
        keyed.sort_by_key(|(i, _)| *i);
        Ok(keyed.into_iter().map(|(_, k)| k).collect())
    }

    /// Index of an asset tag already given one (never makes a new one).
    pub fn tag_known(&self, name: &str) -> Option<i32> {
        self.tags.lock().unwrap().0.get(name).copied()
    }

    /// Index of an asset tag (spec 07, "Tags"): the pinned one, or the next
    /// free index the first time a name is seen.
    pub fn tag(&self, name: &str) -> i32 {
        let mut t = self.tags.lock().unwrap();
        if let Some(i) = t.0.get(name) {
            return *i;
        }
        let i = t.1;
        t.0.insert(name.to_owned(), i);
        t.1 = i + 1;
        i
    }

    /// Fixes a tag index (compare runs pin the capture's).
    pub fn pin_tag(&self, name: &str, index: i32) {
        self.pinned_tags
            .lock()
            .unwrap()
            .insert(name.to_owned(), index);
        let mut t = self.tags.lock().unwrap();
        t.0.insert(name.to_owned(), index);
        t.1 = t.1.max(index + 1);
    }

    /// A map pinned with `pin`, if any (for pins that are not a folder's
    /// indexes, like block group ids).
    pub fn pinned(&self, path: &str) -> Option<Arc<HashMap<String, i32>>> {
        self.indexes.lock().unwrap().get(path).cloned()
    }

    /// The tag indexes pinned so far.
    pub fn pinned_tags(&self) -> HashMap<String, i32> {
        self.pinned_tags.lock().unwrap().clone()
    }

    /// Index of `key` in a registry; `fallback` when the key is absent or unknown.
    pub fn index_or(
        &self,
        path: &str,
        builtin: &[&str],
        key: Option<&str>,
        fallback: i32,
    ) -> Result<i32> {
        let Some(key) = key else { return Ok(fallback) };
        Ok(self
            .indexes(path, builtin)?
            .get(&key.to_lowercase())
            .copied()
            .unwrap_or(fallback))
    }
}

/// `Loaded` slots: a folder's file assets only, and with its contained assets.
const FILES: usize = 0;
const FULL: usize = 1;

/// Size of the files of the folders kept loaded when nothing holds them, in
/// bytes (their JSON takes about eight times that in memory)...
const KEEP_BYTES: usize = 16 << 20;
/// ...but never fewer than this many folders, the most recently used:
/// registries read a few folders over and over while they are built.
const KEEP_MIN: usize = 6;

/// The loaded folders. Registries ask for the same folders again and again,
/// so they stay loaded, but not all of them: every folder at once took
/// hundreds of megabytes, and a folder read again costs little. The most
/// recently used are kept, up to `KEEP_BYTES`; the others are dropped once
/// nothing holds them, and loaded again when asked for. A folder still held
/// elsewhere is found again rather than loaded twice.
#[derive(Default)]
struct Loaded {
    /// Every folder loaded, by store path, while something holds it.
    all: HashMap<String, [Weak<Store>; 2]>,
    /// The folders kept loaded, least recently used first.
    kept: Vec<(String, [Option<Arc<Store>>; 2])>,
}

impl Loaded {
    /// A loaded folder, if any (without marking it used).
    fn peek(&self, path: &str, slot: usize) -> Option<Arc<Store>> {
        self.all.get(path)?[slot].upgrade()
    }

    /// A loaded folder, marked used.
    fn get(&mut self, path: &str, slot: usize) -> Option<Arc<Store>> {
        let s = self.peek(path, slot)?;
        self.keep(path, slot, &s);
        Some(s)
    }

    /// Keeps a folder, as the most recently used.
    fn keep(&mut self, path: &str, slot: usize, s: &Arc<Store>) {
        self.all.entry(path.to_owned()).or_default()[slot] = Arc::downgrade(s);
        let mut e = match self.kept.iter().position(|(p, _)| p == path) {
            Some(i) => self.kept.remove(i),
            None => (path.to_owned(), [None, None]),
        };
        e.1[slot] = Some(s.clone());
        self.kept.push(e);
        let size = |e: &(String, [Option<Arc<Store>>; 2])| {
            e.1.iter().flatten().map(|s| s.bytes).max().unwrap_or(0)
        };
        let mut total: usize = self.kept.iter().map(size).sum();
        while total > KEEP_BYTES && self.kept.len() > KEEP_MIN {
            total -= size(&self.kept[0]);
            self.kept.remove(0);
        }
        self.all
            .retain(|_, w| w.iter().any(|w| w.strong_count() > 0));
    }
}

/// Loads `Server/<path>` (`dir|.ext` for files with another extension).
fn load(pack: &Pack, path: &str) -> Result<Store> {
    match path.split_once('|') {
        Some((dir, ext)) => Store::load_ext(pack, dir, ext),
        None => Store::load(pack, path),
    }
}

/// One-to-one completion of a pinned map (see `Ctx::complete_pins`):
/// pins of keys in `order` first, in order; then pins of other keys (made up
/// at run time), by key; an index already taken loses its later claimant.
/// Keys left without an index take the free ones, lowest first.
pub fn complete(order: &[String], pinned: &HashMap<String, i32>) -> HashMap<String, i32> {
    let mut out = HashMap::new();
    let mut used = std::collections::HashSet::new();
    let lower: Vec<String> = order.iter().map(|k| k.to_lowercase()).collect();
    for k in &lower {
        if let Some(&i) = pinned.get(k) {
            if !out.contains_key(k) && used.insert(i) {
                out.insert(k.clone(), i);
            }
        }
    }
    let mut others: Vec<(&String, &i32)> = pinned
        .iter()
        .filter(|(k, _)| !out.contains_key(*k) && !lower.contains(k))
        .collect();
    others.sort();
    for (k, &i) in others {
        if used.insert(i) {
            out.insert(k.clone(), i);
        }
    }
    let mut next = 0;
    for k in &lower {
        if !out.contains_key(k) {
            while used.contains(&next) {
                next += 1;
            }
            used.insert(next);
            out.insert(k.clone(), next);
        }
    }
    out
}

#[cfg(test)]
mod complete_tests {
    use super::*;

    #[test]
    fn no_duplicate_indexes() {
        let order: Vec<String> = ["A", "B", "C", "D"].iter().map(|s| s.to_string()).collect();
        // B and C claim the same index, D has no pin, `x` is a run-time key.
        let pinned = HashMap::from([
            ("a".to_owned(), 3),
            ("b".to_owned(), 1),
            ("c".to_owned(), 1),
            ("x".to_owned(), 0),
        ]);
        let m = complete(&order, &pinned);
        assert_eq!(m["a"], 3);
        assert_eq!(m["b"], 1);
        assert_eq!(m["x"], 0);
        let mut all: Vec<i32> = m.values().copied().collect();
        all.sort();
        assert_eq!(all, [0, 1, 2, 3, 4]);
    }
}

/// Error for a required field that is missing or malformed.
pub fn invalid(asset: &str, msg: impl Into<String>) -> Error {
    Error::Invalid {
        asset: asset.into(),
        msg: msg.into(),
    }
}

/// Reads an enum field by name.
pub fn enum_or<T>(v: &Value, key: &str, from_name: fn(&str) -> Option<T>, default: T) -> T {
    v.get(key)
        .and_then(Value::as_str)
        .and_then(from_name)
        .unwrap_or(default)
}
