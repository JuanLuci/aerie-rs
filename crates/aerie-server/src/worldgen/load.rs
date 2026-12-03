//! Reading the generator's definition files from the assets, and the seed
//! paths that name every noise.
//!
//! Files reference each other with `{"File": "A.B.C"}`, meaning the file
//! `A/B/C.json` under the world folder; an object with that key stands for
//! the whole file it names. Every noise gets its seed from the path of
//! loaders that led to it: each level appends its own salt to a text, and
//! the seed is a multiple of that text's hash. Texts are only ever hashed,
//! so they are kept as hash and length ([`Text`]).

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value};

use super::java::Text;

/// Where the default world's generator lives in the assets.
pub const WORLD_DIR: &str = "Server/World/Default/";

/// The definition files of one world, by path under its folder.
pub struct Source {
    raw: HashMap<String, Vec<u8>>,
    parsed: Mutex<HashMap<String, Arc<Value>>>,
}

impl Source {
    /// Reads the world folder out of `Assets.zip`.
    pub fn open(assets: &Path) -> Result<Self> {
        let file = std::fs::File::open(assets).with_context(|| format!("{}", assets.display()))?;
        let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file))?;
        let mut raw = HashMap::new();
        for i in 0..zip.len() {
            // Names from the central directory; only the world's entries
            // are opened.
            if !zip
                .name_for_index(i)
                .is_some_and(|n| n.starts_with(WORLD_DIR))
            {
                continue;
            }
            let mut e = zip.by_index(i)?;
            let Some(rel) = e.name().strip_prefix(WORLD_DIR).map(str::to_string) else {
                continue;
            };
            if !e.is_file() {
                continue;
            }
            let mut data = Vec::with_capacity(e.size() as usize);
            e.read_to_end(&mut data)?;
            raw.insert(rel, data);
        }
        if raw.is_empty() {
            bail!(
                "no world generator files under {WORLD_DIR} in {}",
                assets.display()
            );
        }
        Ok(Self::from_files(raw))
    }

    pub fn from_files(raw: HashMap<String, Vec<u8>>) -> Self {
        Self {
            raw,
            parsed: Mutex::new(HashMap::new()),
        }
    }

    /// The parsed file at `path` (relative to the world folder).
    pub fn json(&self, path: &str) -> Result<Arc<Value>> {
        if let Some(v) = self.parsed.lock().unwrap().get(path) {
            return Ok(v.clone());
        }
        let data = self
            .raw
            .get(path)
            .ok_or_else(|| anyhow!("missing file {path}"))?;
        let v = Arc::new(parse_lenient(data).with_context(|| path.to_string())?);
        self.parsed
            .lock()
            .unwrap()
            .insert(path.to_string(), v.clone());
        Ok(v)
    }

    /// The file a `File` reference names: dots become folders.
    pub fn reference(&self, dotted: &str) -> Result<Arc<Value>> {
        self.json(&format!("{}.json", dotted.replace('.', "/")))
    }

    /// The file paths directly inside `dir` (which ends with `/`), names
    /// only, files and folders, sorted.
    pub fn list(&self, dir: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .raw
            .keys()
            .filter_map(|k| k.strip_prefix(dir))
            .map(|rest| match rest.find('/') {
                Some(i) => rest[..i].to_string(),
                None => rest.to_string(),
            })
            .collect();
        out.sort();
        out.dedup();
        out
    }

    pub fn exists(&self, path: &str) -> bool {
        self.raw.contains_key(path)
    }

    /// `v` itself, or the file it stands for when it is `{"File": ...}`.
    pub fn resolve(&self, v: &Value) -> Result<Value> {
        if let Some(Value::String(f)) = v.as_object().and_then(|o| o.get("File")) {
            return Ok((*self.reference(f)?).clone());
        }
        Ok(v.clone())
    }
}

/// Parses JSON the way the official server's reader accepts it: comments
/// allowed, a byte order mark ignored.
pub fn parse_lenient(data: &[u8]) -> Result<Value> {
    let text = std::str::from_utf8(data)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = String::with_capacity(text.len());
    let b = text.as_bytes();
    let mut i = 0;
    let mut in_str = false;
    while i < b.len() {
        let c = b[i];
        if in_str {
            out.push(c as char);
            if c == b'\\' && i + 1 < b.len() {
                out.push(b[i + 1] as char);
                i += 2;
                continue;
            }
            if c == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' => {
                in_str = true;
                out.push('"');
                i += 1;
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
            }
            _ => {
                out.push(c as char);
                i += 1;
            }
        }
    }
    // Bytes were copied one by one; rebuild the UTF-8 text.
    let bytes: Vec<u8> = out.chars().map(|c| c as u32 as u8).collect();
    let text = String::from_utf8(bytes)?;
    Ok(serde_json::from_str(&strip_trailing_commas(&text))?)
}

/// Drops a comma that directly precedes `]` or `}` (outside strings).
fn strip_trailing_commas(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut in_str = false;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if in_str {
            out.push(c);
            if c == b'\\' && i + 1 < b.len() {
                out.push(b[i + 1]);
                i += 2;
                continue;
            }
            if c == b'"' {
                in_str = false;
            }
        } else if c == b'"' {
            in_str = true;
            out.push(c);
        } else if c == b',' {
            let mut j = i + 1;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < b.len() && (b[j] == b']' || b[j] == b'}') {
                i += 1;
                continue;
            }
            out.push(c);
        } else {
            out.push(c);
        }
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

/// A seed path: the text a loader was given (`orig`) and the text it has
/// built so far (`full`). A noise's seed is the hash of `full` (or of
/// `orig` plus its own `Seed` value) times a fixed odd number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeedPath {
    pub orig: Text,
    pub full: Text,
}

const SEED_MULTIPLIER: i32 = 114512143;

impl SeedPath {
    pub fn root(t: Text) -> Self {
        Self { orig: t, full: t }
    }

    pub fn append(self, t: Text) -> Self {
        Self {
            orig: self.orig,
            full: self.full.then(t),
        }
    }

    pub fn append_str(self, s: &str) -> Self {
        self.append(Text::of(s))
    }

    /// The path with `s` appended to the original text instead.
    pub fn with_seed(self, s: &str) -> Self {
        Self {
            orig: self.orig,
            full: self.orig.then_str(s),
        }
    }

    /// Moves the original text: `suffix` goes after it, and what had been
    /// built after it follows.
    pub fn alternate(self, suffix: &str) -> Self {
        let alt = self.orig.then_str(suffix);
        Self {
            orig: alt,
            full: alt.then(self.full.after(self.orig)),
        }
    }

    pub fn value(self) -> i32 {
        self.full.hash.wrapping_mul(SEED_MULTIPLIER)
    }
}

/// A definition object being read, with the file source at hand.
#[derive(Clone)]
pub struct Node<'a> {
    pub src: &'a Source,
    pub v: Shared,
}

/// A value inside a shared tree: the tree (a parsed file, or a copy made
/// for a loose value) is held, and the value is found in it. Children and
/// file references are taken without copying anything, where reading
/// owned values copied every subtree once per level above it (and every
/// referenced file in full each time it was named).
#[derive(Clone)]
pub struct Shared {
    root: Arc<Value>,
    at: *const Value,
}

// SAFETY: `at` points into `*root`, which `root` keeps alive and nothing
// mutates (the tree is only ever read), so the pointer is valid for as long
// as this handle exists and may be shared like `&Value`.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Shared {
    fn whole(root: Arc<Value>) -> Self {
        let at = Arc::as_ptr(&root);
        Self { root, at }
    }

    /// `v`, which must be inside this tree.
    fn inside(&self, v: &Value) -> Self {
        Self {
            root: self.root.clone(),
            at: v,
        }
    }
}

impl std::ops::Deref for Shared {
    type Target = Value;
    fn deref(&self) -> &Value {
        // SAFETY: see the `Send`/`Sync` note above.
        unsafe { &*self.at }
    }
}

impl std::fmt::Display for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (**self).fmt(f)
    }
}

static NULL: Value = Value::Null;

impl<'a> Node<'a> {
    /// The node for `v`, standing for the file it names if it is a
    /// reference. A loose value (not a reference) is copied once; values
    /// inside a node are better taken with [`Node::get`] or [`Node::child`].
    pub fn new(src: &'a Source, v: &Value) -> Result<Self> {
        if let Some(Value::String(f)) = v.as_object().and_then(|o| o.get("File")) {
            return Ok(Self {
                src,
                v: Shared::whole(src.reference(f)?),
            });
        }
        Ok(Self {
            src,
            v: Shared::whole(Arc::new(v.clone())),
        })
    }

    /// The whole file at `path` (relative to the world folder), uncopied.
    pub fn file(src: &'a Source, path: &str) -> Result<Self> {
        Ok(Self {
            src,
            v: Shared::whole(src.json(path)?),
        })
    }

    /// The node for `v`, a value inside this node's tree (an element of
    /// [`Node::items`] or of its object), following a reference.
    fn child(&self, v: &Value) -> Result<Node<'a>> {
        if let Some(Value::String(f)) = v.as_object().and_then(|o| o.get("File")) {
            return Ok(Node {
                src: self.src,
                v: Shared::whole(self.src.reference(f)?),
            });
        }
        Ok(Node {
            src: self.src,
            v: self.v.inside(v),
        })
    }

    /// The elements of an array node, each following a reference.
    pub fn items(&self) -> Result<Vec<Node<'a>>> {
        match &*self.v {
            Value::Array(a) => a.iter().map(|e| self.child(e)).collect(),
            v => bail!("expected an array, got {v}"),
        }
    }

    /// The entries of an object node, each value following a reference.
    pub fn entries(&self) -> Result<Vec<(&str, Node<'a>)>> {
        match &*self.v {
            Value::Object(o) => o
                .iter()
                .map(|(k, e)| Ok((k.as_str(), self.child(e)?)))
                .collect(),
            v => bail!("expected an object, got {v}"),
        }
    }

    pub fn obj(&self) -> Option<&Map<String, Value>> {
        self.v.as_object()
    }

    pub fn has(&self, k: &str) -> bool {
        self.obj().is_some_and(|o| o.contains_key(k))
    }

    /// The raw value under `k` (references not followed).
    pub fn raw(&self, k: &str) -> &Value {
        self.obj().and_then(|o| o.get(k)).unwrap_or(&NULL)
    }

    /// The value under `k`, following a reference.
    pub fn get(&self, k: &str) -> Result<Option<Node<'a>>> {
        match self.obj().and_then(|o| o.get(k)) {
            None => Ok(None),
            Some(v) => Ok(Some(self.child(v)?)),
        }
    }

    pub fn req(&self, k: &str) -> Result<Node<'a>> {
        self.get(k)?.ok_or_else(|| anyhow!("missing property {k}"))
    }

    pub fn f64_or(&self, k: &str, d: f64) -> Result<f64> {
        match self.get(k)? {
            None => Ok(d),
            Some(n) => n.as_f64(),
        }
    }

    pub fn i32_or(&self, k: &str, d: i32) -> Result<i32> {
        match self.get(k)? {
            None => Ok(d),
            Some(n) => n.as_i32(),
        }
    }

    pub fn str_or(&self, k: &str, d: &str) -> Result<String> {
        match self.get(k)? {
            None => Ok(d.to_string()),
            Some(n) => n.as_str().map(str::to_string),
        }
    }

    pub fn as_f64(&self) -> Result<f64> {
        json_f64(&self.v)
    }

    pub fn as_i32(&self) -> Result<i32> {
        json_i32(&self.v)
    }

    pub fn as_str(&self) -> Result<&str> {
        match &*self.v {
            Value::String(s) => Ok(s),
            Value::Number(_) | Value::Bool(_) => bail!("expected a string, got {}", self.v),
            _ => bail!("expected a string, got {}", self.v),
        }
    }

    pub fn array(&self) -> Result<Vec<Value>> {
        match &*self.v {
            Value::Array(a) => Ok(a.clone()),
            _ => bail!("expected an array, got {}", self.v),
        }
    }
}

/// A number as the official reader converts it: strings holding numbers
/// count too.
pub fn json_f64(v: &Value) -> Result<f64> {
    match v {
        Value::Number(n) => n.as_f64().ok_or_else(|| anyhow!("bad number {n}")),
        Value::String(s) => s.trim().parse().map_err(|_| anyhow!("not a number: {s}")),
        _ => bail!("expected a number, got {v}"),
    }
}

/// An integer the way the official reader truncates a number to one.
pub fn json_i32(v: &Value) -> Result<i32> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i as i32)
            } else {
                Ok(n.as_f64().unwrap_or(0.0) as i32)
            }
        }
        _ => Ok(json_f64(v)? as i32),
    }
}

/// A single-precision number parsed from its text, as the official reader
/// does for thresholds.
pub fn json_f32(v: &Value) -> Result<f32> {
    match v {
        Value::Number(n) => n
            .to_string()
            .parse::<f32>()
            .map_err(|_| anyhow!("bad number {n}")),
        _ => Ok(json_f64(v)? as f32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_paths_compose_like_texts() {
        let root = SeedPath::root(Text::of("Root"));
        let p = root.append_str(".A").append_str(".B");
        assert_eq!(p.full, Text::of("Root.A.B"));
        let s = p.with_seed("Name");
        assert_eq!(s.full, Text::of("RootName"));
        let alt = p.alternate(".X#0");
        assert_eq!(alt.orig, Text::of("Root.X#0"));
        assert_eq!(alt.full, Text::of("Root.X#0.A.B"));
        assert_eq!(
            SeedPath::root(Text::of("a")).value(),
            Text::of("a").hash.wrapping_mul(114512143)
        );
    }

    #[test]
    fn lenient_json() {
        let v = parse_lenient(b"\xef\xbb\xbf{\"a\": [1, 2,], // note\n \"b\": \"x//y\" /* c */,}")
            .unwrap();
        assert_eq!(v["a"].as_array().unwrap().len(), 2);
        assert_eq!(v["b"], "x//y");
    }
}
