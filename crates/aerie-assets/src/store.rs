//! One asset folder (spec 07, "Loading").
//!
//! - Every `.json` under `Server/<path>/` is an asset; its key is the file name
//!   without extension.
//! - A `Parent` key names another asset of the same folder to inherit from.
//!   **Only some fields inherit**, and which ones depends on the asset type
//!   (most do not). `assets` holds every field merged down the parent chain;
//!   `own` holds what each file says itself; `inherited` merges just the
//!   fields a registry names. Merging: the child's value replaces the
//!   parent's, nested objects merge field by field.
//! - Indexed registries number their assets: built-in entries first, then
//!   the assets without a parent, then those with one (see `index_order`).

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use serde_json::{Map, Value};

use crate::{Error, Result, chm::Chm, pack::Pack};

/// A folder's assets, by key.
#[derive(Clone)]
pub struct Store {
    pub path: String,
    /// Every field merged down the parent chain (merged when first read).
    pub assets: Resolved,
    /// Each file's own fields, without inheritance (`Parent` removed).
    pub own: Values,
    /// File path inside the pack, by key.
    pub files: BTreeMap<String, String>,
    /// Parent key, for assets that name one.
    pub parents: BTreeMap<String, String>,
    /// Keys of the contained assets (no file), in the order found.
    pub contained: Vec<String>,
    /// For each contained asset, the type and key of the asset it was
    /// written in.
    pub contained_files: BTreeMap<String, (String, String, String)>,
    /// Size of the folder's files, in bytes.
    pub bytes: usize,
    /// `resolved` results by (class, key): registries resolve the same assets
    /// many times, and a child reuses its parent's.
    merged_memo: Arc<std::sync::Mutex<std::collections::HashMap<(String, String), Arc<Value>>>>,
}

/// JSON values by key. Each value is shared (`Arc`): the store of a folder
/// with its contained assets, and the merged value of an asset without a
/// parent, point at the same JSON as the file-only store instead of copies.
#[derive(Clone, Default)]
pub struct Values(BTreeMap<String, Arc<Value>>);

impl Values {
    pub fn get<Q>(&self, key: &Q) -> Option<&Value>
    where
        String: std::borrow::Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.0.get(key).map(|v| &**v)
    }

    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        String: std::borrow::Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.0.contains_key(key)
    }

    pub fn keys(&self) -> std::collections::btree_map::Keys<'_, String, Arc<Value>> {
        self.0.keys()
    }

    pub fn values(&self) -> impl DoubleEndedIterator<Item = &Value> {
        self.0.values().map(|v| &**v)
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&String, &Value)> {
        self.0.iter().map(|(k, v)| (k, &**v))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn insert(&mut self, key: String, value: Value) {
        self.0.insert(key, Arc::new(value));
    }
}

impl<Q> std::ops::Index<&Q> for Values
where
    String: std::borrow::Borrow<Q>,
    Q: Ord + ?Sized,
{
    type Output = Value;
    fn index(&self, key: &Q) -> &Value {
        self.get(key).expect("no asset with this key")
    }
}

impl<'a> IntoIterator for &'a Values {
    type Item = (&'a String, &'a Value);
    type IntoIter = std::iter::Map<
        std::collections::btree_map::Iter<'a, String, Arc<Value>>,
        fn((&'a String, &'a Arc<Value>)) -> (&'a String, &'a Value),
    >;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter().map(|(k, v)| (k, &**v))
    }
}

impl FromIterator<(String, Value)> for Values {
    fn from_iter<I: IntoIterator<Item = (String, Value)>>(it: I) -> Self {
        Self(it.into_iter().map(|(k, v)| (k, Arc::new(v))).collect())
    }
}

impl From<BTreeMap<String, Value>> for Values {
    fn from(m: BTreeMap<String, Value>) -> Self {
        m.into_iter().collect()
    }
}

/// Every asset merged down its parent chain, merged the first time it is
/// read and kept from then on: most folders are read through `resolved` and
/// `own`, never here, and a merged copy of every asset took hundreds of
/// megabytes. An asset without a parent is its own value, shared.
#[derive(Clone, Default)]
pub struct Resolved(BTreeMap<String, Entry>);

#[derive(Clone)]
struct Entry {
    own: Arc<Value>,
    parent: Option<String>,
    merged: OnceLock<Arc<Value>>,
}

impl Resolved {
    /// `parents` must name only keys of `own`, without cycles (`check_chains`).
    fn new(own: &Values, parents: &BTreeMap<String, String>) -> Self {
        Self(
            own.0
                .iter()
                .map(|(k, v)| {
                    let e = Entry {
                        own: v.clone(),
                        parent: parents.get(k).cloned(),
                        merged: OnceLock::new(),
                    };
                    (k.clone(), e)
                })
                .collect(),
        )
    }

    fn entry_value<'a>(&'a self, e: &'a Entry) -> &'a Value {
        e.merged.get_or_init(|| match &e.parent {
            None => e.own.clone(),
            Some(p) => Arc::new(merge(self.entry_value(&self.0[p]), &e.own)),
        })
    }

    pub fn get<Q>(&self, key: &Q) -> Option<&Value>
    where
        String: std::borrow::Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.0.get(key).map(|e| self.entry_value(e))
    }

    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        String: std::borrow::Borrow<Q>,
        Q: Ord + ?Sized,
    {
        self.0.contains_key(key)
    }

    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &String> + ExactSizeIterator + Clone {
        self.0.keys()
    }

    pub fn values(&self) -> impl DoubleEndedIterator<Item = &Value> {
        self.0.values().map(|e| self.entry_value(e))
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&String, &Value)> {
        self.0.iter().map(|(k, e)| (k, self.entry_value(e)))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<Q> std::ops::Index<&Q> for Resolved
where
    String: std::borrow::Borrow<Q>,
    Q: Ord + ?Sized,
{
    type Output = Value;
    fn index(&self, key: &Q) -> &Value {
        self.get(key).expect("no asset with this key")
    }
}

impl<'a> IntoIterator for &'a Resolved {
    type Item = (&'a String, &'a Value);
    type IntoIter = Box<dyn Iterator<Item = (&'a String, &'a Value)> + 'a>;
    fn into_iter(self) -> Self::IntoIter {
        Box::new(self.iter())
    }
}

/// Parses Hytale's JSON, which tolerates comments and trailing commas.
pub fn parse(file: &str, bytes: &[u8]) -> Result<Value> {
    let text = std::str::from_utf8(bytes).map_err(|e| Error::Json {
        file: file.into(),
        msg: e.to_string(),
    })?;
    let text = text.trim_start_matches('\u{feff}');
    serde_json::from_str(text)
        .or_else(|_| json5::from_str(text))
        .map(compact)
        .map_err(|e| Error::Json {
            file: file.into(),
            msg: e.to_string(),
        })
}

/// The same JSON with no spare capacity: parsing grows objects and arrays
/// by doubling, and every asset is kept for the whole build.
pub fn compact(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut out = Map::with_capacity(m.len());
            for (k, x) in m {
                out.insert(k, compact(x));
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.into_iter().map(compact).collect()),
        v => v,
    }
}

/// Child over parent: objects merge key by key, everything else is replaced.
pub fn merge(parent: &Value, child: &Value) -> Value {
    match (parent, child) {
        (Value::Object(p), Value::Object(c)) => {
            let mut out: Map<String, Value> = p.clone();
            for (k, v) in c {
                let merged = match p.get(k) {
                    Some(pv) => merge(pv, v),
                    None => v.clone(),
                };
                out.insert(k.clone(), merged);
            }
            out.into()
        }
        _ => child.clone(),
    }
}

impl Store {
    /// A folder with no assets (for built-in entries).
    pub fn empty(path: &str) -> Self {
        Self {
            path: path.into(),
            assets: Resolved::default(),
            own: Values::default(),
            files: BTreeMap::new(),
            parents: BTreeMap::new(),
            contained: Vec::new(),
            contained_files: BTreeMap::new(),
            bytes: 0,
            merged_memo: Default::default(),
        }
    }

    pub fn load(pack: &Pack, path: &str) -> Result<Self> {
        Self::load_ext(pack, path, ".json")
    }

    /// Assets of `Server/<path>` whose files end in `ext` (most use `.json`).
    pub fn load_ext(pack: &Pack, path: &str, ext: &str) -> Result<Self> {
        let mut raw = BTreeMap::new();
        let mut named = BTreeMap::new();
        let mut files = BTreeMap::new();
        let mut bytes = 0;
        let names = pack.list(&format!("Server/{path}"), ext);
        for (name, parsed) in names.iter().copied().zip(read_parsed(pack, &names)) {
            let key = name
                .rsplit('/')
                .next()
                .unwrap()
                .trim_end_matches(ext)
                .to_owned();
            let (len, mut v) = parsed?;
            bytes += len;
            match v.get("Parent").and_then(Value::as_str) {
                Some(p) => {
                    named.insert(key.clone(), p.to_owned());
                }
                None => {
                    named.remove(&key);
                }
            }
            if let Value::Object(m) = &mut v {
                m.remove("Parent");
            }
            raw.insert(key.clone(), Arc::new(v));
            files.insert(key, name.to_owned());
        }
        let mut s = Self::build(path, raw, named, files, Vec::new(), false)?;
        s.bytes = bytes;
        Ok(s)
    }

    /// This folder's file assets plus the contained assets of its type
    /// (spec 07, "Contained assets"), which come after the files in index
    /// order. A contained asset whose parent is missing inherits nothing.
    /// The file assets' JSON is shared with `self`, not copied.
    pub fn with_contained(&self, extra: &[crate::contained::Contained]) -> Result<Self> {
        if extra.is_empty() {
            return Ok(self.clone());
        }
        let mut raw = self.own.0.clone();
        let mut named: BTreeMap<String, String> = self
            .parents
            .iter()
            .filter(|(k, _)| !self.contained.contains(k) && raw.contains_key(*k))
            .map(|(k, p)| (k.clone(), p.clone()))
            .collect();
        let mut order = Vec::new();
        let mut cfiles = BTreeMap::new();
        for c in extra {
            if raw.contains_key(&c.key) {
                continue;
            }
            let v = match c.value.get("Parent") {
                Some(_) => {
                    let mut v = (*c.value).clone();
                    if let Value::Object(m) = &mut v {
                        m.remove("Parent");
                    }
                    Arc::new(v)
                }
                None => c.value.clone(),
            };
            raw.insert(c.key.clone(), v);
            cfiles.insert(
                c.key.clone(),
                (c.owner_class.clone(), c.owner.clone(), c.root_class.clone()),
            );
            if let Some(p) = &c.parent {
                named.insert(c.key.clone(), p.clone());
            }
            order.push(c.key.clone());
        }
        let mut s = Self::build(&self.path, raw, named, self.files.clone(), order, true)?;
        s.contained_files = cfiles;
        s.bytes = self.bytes;
        Ok(s)
    }

    /// `raw` holds every asset without its `Parent`; `named` the parent each
    /// one names (a file's `Parent`, or a contained asset's); `contained`
    /// lists the contained keys in order.
    fn build(
        path: &str,
        raw: BTreeMap<String, Arc<Value>>,
        named: BTreeMap<String, String>,
        files: BTreeMap<String, String>,
        contained: Vec<String>,
        lenient: bool,
    ) -> Result<Self> {
        let lower: std::collections::HashMap<String, String> =
            raw.keys().map(|k| (k.to_lowercase(), k.clone())).collect();
        let mut parents = BTreeMap::new();
        for (key, p) in &named {
            let p = lower.get(&p.to_lowercase()).cloned().unwrap_or(p.clone());
            if lenient && !raw.contains_key(&p) {
                continue;
            }
            parents.insert(key.clone(), p);
        }
        for key in raw.keys() {
            check_chain(&raw, &parents, key, 0)?;
        }
        let own = Values(raw);
        Ok(Self {
            path: path.into(),
            assets: Resolved::new(&own, &parents),
            own,
            files,
            parents,
            contained,
            contained_files: BTreeMap::new(),
            bytes: 0,
            merged_memo: Default::default(),
        })
    }

    /// The asset's own fields, plus each of `keys` taken from the nearest of
    /// the asset and its ancestors that sets it.
    pub fn inherited(&self, key: &str, keys: &[&str]) -> Value {
        let mut out = self.own.get(key).cloned().unwrap_or(Value::Null);
        let mut chain = Vec::new();
        let mut k = self.parents.get(key);
        while let Some(p) = k {
            if chain.len() > 32 || !self.own.contains_key(p) {
                break;
            }
            chain.push(p.clone());
            k = self.parents.get(p);
        }
        if let Value::Object(m) = &mut out {
            for name in keys {
                let mut acc: Option<Value> = None;
                for p in chain
                    .iter()
                    .rev()
                    .map(String::as_str)
                    .chain(std::iter::once(key))
                {
                    if let Some(v) = self.own.get(p).and_then(|a| a.get(*name)) {
                        // The nearest value wins whole: inside nested objects the
                        // fields almost never inherit (see `nested` for those that do).
                        acc = Some(v.clone());
                    }
                }
                if let Some(v) = acc {
                    m.insert((*name).to_owned(), v);
                }
            }
        }
        out
    }

    /// The asset resolved down its parent chain by the rules of its type's
    /// schema (spec 07, "Inheritance"): which fields inherit, and inside
    /// object fields which of their fields do. `class` is the schema name of
    /// the folder's type (`EntityEffect`).
    pub fn resolved(&self, key: &str, class: &str) -> Value {
        let mut chain = vec![key.to_owned()];
        let mut k = self.parents.get(key);
        let mut whole = true;
        while let Some(p) = k {
            if chain.len() > 32 || chain.contains(p) {
                whole = false;
                break;
            }
            if !self.own.contains_key(p) {
                break;
            }
            chain.push(p.clone());
            k = self.parents.get(p);
        }
        if !whole {
            // A cycle or a chain cut at 32: each key's own chain differs
            // from the suffix, so merge it whole, as before.
            let values: Vec<&Value> = chain.iter().rev().filter_map(|k| self.own.get(k)).collect();
            return crate::schema::get().inherit_chain(class, &values);
        }
        // Every suffix of the chain is the chain of its first key: merge from
        // the top, reusing what is already merged.
        let schema = crate::schema::get();
        let mut memo = self.merged_memo.lock().unwrap();
        let mut prev: Option<Arc<Value>> = None;
        for k in chain.iter().rev() {
            let id = (class.to_owned(), k.clone());
            if let Some(v) = memo.get(&id) {
                prev = Some(v.clone());
                continue;
            }
            let Some(own) = self.own.get(k) else { continue };
            let v = Arc::new(schema.inherit_next(class, own, prev.as_deref()));
            memo.insert(id, v.clone());
            prev = Some(v);
        }
        prev.map(|v| (*v).clone()).unwrap_or(Value::Null)
    }

    /// A map field whose entries combine down the parent chain: the child's
    /// entries replace the parent's entries with the same key.
    pub fn combined_map(&self, key: &str, field: &str) -> Option<Map<String, Value>> {
        let parent = self
            .parents
            .get(key)
            .filter(|p| self.own.contains_key(*p) && *p != key);
        let mut out = parent.and_then(|p| self.combined_map(p, field));
        if let Some(Value::Object(own)) = self.own.get(key).and_then(|a| a.get(field)) {
            let m = out.get_or_insert_with(Map::new);
            for (k, v) in own {
                m.insert(k.clone(), v.clone());
            }
        }
        out
    }

    /// A nested object field that inherits as a whole, but inside which only
    /// `subkeys` inherit: when the asset sets `field` itself, its object is
    /// used with just `subkeys` filled in from the parent's; otherwise the
    /// parent's object is used as it is.
    pub fn nested(&self, key: &str, field: &str, subkeys: &[&str]) -> Option<Value> {
        let parent = self
            .parents
            .get(key)
            .filter(|p| self.own.contains_key(*p) && *p != key);
        let from_parent = parent.and_then(|p| self.nested(p, field, subkeys));
        match self.own.get(key).and_then(|a| a.get(field)) {
            Some(own) => {
                let mut out = own.clone();
                if let (Value::Object(m), Some(Value::Object(pm))) = (&mut out, &from_parent) {
                    for k in subkeys {
                        if !m.contains_key(*k) {
                            if let Some(v) = pm.get(*k) {
                                m.insert((*k).to_owned(), v.clone());
                            }
                        }
                    }
                }
                Some(out)
            }
            None => from_parent,
        }
    }

    /// Keys in index order (spec 07, "Indexes"): `builtin` first; then the
    /// assets without a parent, in reverse alphabetical order of their paths;
    /// then the assets with a parent, in passes (each pass takes those whose
    /// parent is already loaded) in the iteration order of the official
    /// loader's waiting map. That last order is not stable even on the
    /// official server: keys in the same hash bucket can swap between runs.
    pub fn index_order(&self, builtin: &[&str]) -> Vec<String> {
        // Keys are case-insensitive: a file named like a built-in entry
        // replaces it and keeps its index, under the file's spelling.
        let is_builtin = |k: &str| builtin.iter().any(|b| b.eq_ignore_ascii_case(k));
        let mut by_path: Vec<(&String, &String)> = self
            .files
            .iter()
            .filter(|(k, _)| !is_builtin(k))
            .map(|(k, p)| (p, k))
            .collect();
        by_path.sort();
        by_path.reverse();

        let mut out: Vec<String> = builtin
            .iter()
            .map(|b| {
                self.files
                    .keys()
                    .find(|k| k.eq_ignore_ascii_case(b))
                    .cloned()
                    .unwrap_or_else(|| b.to_string())
            })
            .collect();
        let mut loaded: std::collections::HashSet<String> = out.iter().cloned().collect();
        let mut waiting = Chm::default();
        for (_, k) in &by_path {
            if self.parents.contains_key(*k) {
                waiting.insert(k);
            } else {
                out.push((*k).clone());
                loaded.insert((*k).clone());
            }
        }
        while !waiting.is_empty() {
            let keys = waiting.keys();
            let waiting_set: std::collections::HashSet<&str> =
                keys.iter().map(String::as_str).collect();
            let now: Vec<String> = keys
                .iter()
                .filter(|k| {
                    let p = &self.parents[*k];
                    loaded.contains(p) || !waiting_set.contains(p.as_str())
                })
                .cloned()
                .collect();
            if now.is_empty() {
                break;
            }
            for k in &now {
                waiting.remove(k);
                loaded.insert(k.clone());
            }
            out.extend(now);
        }
        // Contained assets after the files (spec 07, "Contained assets"). The
        // official loader adds them in batches, one per owner type and nesting
        // level, in the order the batches are found. In a batch the owners come
        // in the iteration order of a `HashMap` keyed by owner, each owner's
        // assets in the order written; those with a parent wait, like file
        // assets, in passes.
        // Batches: (outermost owner type, owner type, nesting level). Those
        // written inside this folder's own assets load with the folder; the
        // others load later with their owner's folder.
        let mut batches: Vec<((String, String, usize), Vec<&String>)> = Vec::new();
        for k in &self.contained {
            let (oc, ok, rc) = &self.contained_files[k];
            let id = (
                rc.clone(),
                oc.clone(),
                ok.chars().take_while(|c| *c == '*').count(),
            );
            match batches.iter_mut().find(|(b, _)| *b == id) {
                Some((_, v)) => v.push(k),
                None => batches.push((id, vec![k])),
            }
        }
        let own_class = crate::schema::get()
            .asset_types()
            .into_iter()
            .find(|t| t.store_path() == self.path)
            .map(|t| t.name.to_owned());
        let first_root: Vec<String> = {
            let mut v: Vec<String> = Vec::new();
            for (b, _) in &batches {
                if !v.contains(&b.0) {
                    v.push(b.0.clone());
                }
            }
            v
        };
        batches.sort_by_key(|((rc, oc, depth), _)| {
            let own = Some(rc) != own_class.as_ref();
            let pos = first_root
                .iter()
                .position(|r| r == rc)
                .unwrap_or(usize::MAX);
            // An item's states are items themselves, and the blocks inside
            // them load with the item level they are in: after every nesting
            // level of the blocks' own states (the official order of the
            // block registry: block states, their nested states, then the
            // blocks of item states).
            let later =
                own_class.as_deref() == Some("BlockType") && oc == "Item" && rc == oc && *depth > 0;
            (own, pos, later, *depth)
        });
        for (_, keys) in batches {
            let owners: Vec<String> = keys
                .iter()
                .map(|k| self.contained_files[*k].1.clone())
                .collect();
            // Each owner's keys in the order written.
            let mut by_owner: std::collections::HashMap<&str, Vec<&String>> =
                std::collections::HashMap::new();
            for (k, o) in keys.iter().zip(&owners) {
                by_owner.entry(o.as_str()).or_default().push(k);
            }
            let mut waiting = Chm::default();
            for o in crate::chm::hashmap_order(&owners) {
                for k in by_owner.get(o.as_str()).into_iter().flatten() {
                    if self.parents.contains_key(*k) {
                        waiting.insert(k);
                    } else {
                        out.push((*k).clone());
                        loaded.insert((*k).clone());
                    }
                }
            }
            while !waiting.is_empty() {
                let wk = waiting.keys();
                let wk_set: std::collections::HashSet<&str> =
                    wk.iter().map(String::as_str).collect();
                let mut now: Vec<String> = wk
                    .iter()
                    .filter(|k| {
                        let p = &self.parents[*k];
                        loaded.contains(p) || !wk_set.contains(p.as_str())
                    })
                    .cloned()
                    .collect();
                if now.is_empty() {
                    now = wk;
                }
                for k in &now {
                    waiting.remove(k);
                    loaded.insert(k.clone());
                }
                out.extend(now);
            }
        }
        out
    }
}

/// Reads and parses `names` (with their sizes), on every core when there
/// are many: a cold start parses thousands of files. Results keep the
/// order of `names`.
fn read_parsed(pack: &Pack, names: &[&str]) -> Vec<Result<(usize, Value)>> {
    let one = |name: &str| -> Result<(usize, Value)> {
        let text = pack.read(name)?;
        Ok((text.len(), parse(name, &text)?))
    };
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    if names.len() < 16 || threads < 2 {
        return names.iter().map(|n| one(n)).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut out: Vec<Option<Result<(usize, Value)>>> = (0..names.len()).map(|_| None).collect();
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads.min(names.len()))
            .map(|_| {
                s.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(n) = names.get(i) else { return done };
                        done.push((i, one(n)));
                    }
                })
            })
            .collect();
        for w in workers {
            for (i, r) in w.join().expect("asset parsing thread panicked") {
                out[i] = Some(r);
            }
        }
    });
    out.into_iter()
        .map(|r| r.expect("every file read"))
        .collect()
}

/// Fails as merging the asset down its parent chain would: a parent that
/// is missing, or a chain too deep (a cycle).
fn check_chain(
    raw: &BTreeMap<String, Arc<Value>>,
    parents: &BTreeMap<String, String>,
    key: &str,
    depth: usize,
) -> Result<()> {
    let Some(parent) = parents.get(key) else {
        return Ok(());
    };
    if depth > 32 {
        return Err(Error::Invalid {
            asset: key.into(),
            msg: "Parent chain too deep".into(),
        });
    }
    if !raw.contains_key(parent) {
        return Err(Error::MissingParent {
            asset: key.into(),
            parent: parent.clone(),
        });
    }
    check_chain(raw, parents, parent, depth + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn child_overrides_and_nested_objects_merge() {
        let p = json!({"A": 1, "N": {"x": 1, "y": 2}, "L": [1, 2]});
        let c = json!({"A": 5, "N": {"y": 9}, "L": [3]});
        assert_eq!(
            merge(&p, &c),
            json!({"A": 5, "N": {"x": 1, "y": 9}, "L": [3]})
        );
    }

    #[test]
    fn lenient_json() {
        assert_eq!(
            parse("t", b"{ // c\n \"a\": 1, }").unwrap(),
            json!({"a": 1})
        );
    }
}
