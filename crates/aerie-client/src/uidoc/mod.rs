//! The game's interface language: the pages a server opens (`CustomPage`,
//! spec 33) and the in-game screens, drawn from the `.ui` documents, the
//! pictures and the translations of the player's own Assets.zip, read at
//! run time. None of those files is part of Aerie.
//!
//! `parse` reads a document, `eval` resolves it into controls, `page` keeps
//! a page and applies a server's commands to it, `view` lays it out and
//! draws it.

pub mod eval;
pub mod inventory;
pub mod page;
pub mod parse;
pub mod view;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard};

use aerie_assets::pack::Pack;

use eval::DocCtx;

/// Where the interface documents are in the assets.
pub const ROOT: &str = "Common/UI/Custom/";

/// Documents and pictures of the official client's own interface (its
/// `Data/Game/Interface/` folder, see `setup::client_data`) are named with
/// this in front: `@client/InGame/Hud/Hotbar.ui`. What they import and the
/// pictures they name stay in that folder.
pub const CLIENT: &str = "@client/";

/// Documents, translations and pictures, read once from the assets (and
/// from the official client's interface folder, when there is one).
pub struct Library {
    pack: Option<Pack>,
    /// The official client's `Data` folder.
    client: Option<std::path::PathBuf>,
    docs: RefCell<HashMap<String, Option<Rc<DocCtx>>>>,
    lang: HashMap<String, String>,
}

/// Reads a file the library names: `@client/…` from the client's
/// interface folder, anything else from the assets.
fn read_file(pack: Option<&Pack>, client: Option<&std::path::Path>, key: &str) -> Option<Vec<u8>> {
    match key.strip_prefix(CLIENT) {
        Some(rest) => std::fs::read(client?.join("Game/Interface").join(rest)).ok(),
        None => pack?.read(key).ok(),
    }
}

impl Library {
    pub fn new(pack: Option<Pack>) -> Self {
        let lang = pack.as_ref().map(read_lang).unwrap_or_default();
        Self {
            pack,
            client: None,
            docs: RefCell::new(HashMap::new()),
            lang,
        }
    }

    /// The official client's `Data` folder as a second source (its
    /// documents and pictures under [`CLIENT`]).
    pub fn with_client(mut self, data: Option<std::path::PathBuf>) -> Self {
        self.client = data;
        self
    }

    /// Whether the official client's interface is there to draw from.
    pub fn has_client(&self) -> bool {
        self.client
            .as_ref()
            .is_some_and(|c| c.join("Game/Interface").is_dir())
    }

    /// The document at `path` (under [`ROOT`], `a/../b` resolved).
    pub fn doc(&self, path: &str) -> Option<Rc<DocCtx>> {
        let path = norm(path);
        if let Some(d) = self.docs.borrow().get(&path) {
            return d.clone();
        }
        // Not found or unreadable is remembered too; a cycle sees None.
        self.docs.borrow_mut().insert(path.clone(), None);
        let d = self.load(&path);
        self.docs.borrow_mut().insert(path, d.clone());
        d
    }

    fn load(&self, path: &str) -> Option<Rc<DocCtx>> {
        let key = if path.starts_with(CLIENT) {
            path.to_owned()
        } else {
            format!("{ROOT}{path}")
        };
        let bytes = read_file(self.pack.as_ref(), self.client.as_deref(), &key)?;
        let src = String::from_utf8_lossy(&bytes);
        self.compile(path, &src)
    }

    /// A document from source text (`path` places its relative imports).
    pub fn compile(&self, path: &str, src: &str) -> Option<Rc<DocCtx>> {
        let doc = match parse::parse(src) {
            Ok(d) => d,
            Err(e) => {
                log::warn!("interface document {path}: {e:#}");
                return None;
            }
        };
        let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
        let mut imports = HashMap::new();
        for (name, file) in &doc.imports {
            let p = if dir.is_empty() {
                file.clone()
            } else {
                format!("{dir}/{file}")
            };
            match self.doc(&p) {
                Some(d) => {
                    imports.insert(name.clone(), d);
                }
                None => {
                    log::warn!("interface document {path}: ${name} = \"{file}\" not found ({p})")
                }
            }
        }
        Some(DocCtx::new(path.to_owned(), doc, imports))
    }

    /// The text of a translation key, with `{name}` filled from `params`.
    pub fn text(&self, key: &str, params: &[(String, String)]) -> String {
        let Some(t) = self.lang.get(key) else {
            return key.to_owned();
        };
        fill(t, params)
    }

    pub fn has_text(&self, key: &str) -> bool {
        self.lang.contains_key(key)
    }

    /// The picture at `path` in the sheet the UI pass samples.
    pub fn picture(&self, path: &str) -> Option<Pic> {
        picture(self.pack.as_ref(), self.client.as_deref(), path)
    }
}

/// A translation's `{name}` placeholders filled from `params`, in the forms
/// the texts use: `{name}`, `{name, number}` and `{name, plural, one {…}
/// other {…}}` (`#` is the number).
pub fn fill(t: &str, params: &[(String, String)]) -> String {
    let c: Vec<char> = t.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] != '{' {
            out.push(c[i]);
            i += 1;
            continue;
        }
        // The whole `{…}`, nested braces included.
        let (mut depth, mut j) = (0, i);
        while j < c.len() {
            match c[j] {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        let inner: String = c[i + 1..j.min(c.len())].iter().collect();
        let mut parts = inner.splitn(3, ',').map(str::trim);
        let name = parts.next().unwrap_or("");
        let kind = parts.next().unwrap_or("");
        let value = params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str());
        match value {
            None => out.push_str(&c[i..(j + 1).min(c.len())].iter().collect::<String>()),
            Some(v) if kind == "plural" => {
                let cases = parts.next().unwrap_or("");
                let n: f64 = v.parse().unwrap_or(0.0);
                let pick = |key: &str| {
                    let at = cases
                        .find(&format!("{key} {{"))
                        .or_else(|| cases.find(&format!("{key}{{")))?;
                    let open = at + cases[at..].find('{')?;
                    let mut d = 0;
                    for (k, ch) in cases[open..].char_indices() {
                        match ch {
                            '{' => d += 1,
                            '}' => {
                                d -= 1;
                                if d == 0 {
                                    return Some(cases[open + 1..open + k].to_owned());
                                }
                            }
                            _ => {}
                        }
                    }
                    None
                };
                let exact = format!("={}", n as i64);
                let text = pick(&exact)
                    .or_else(|| if n == 1.0 { pick("one") } else { None })
                    .or_else(|| pick("other"))
                    .unwrap_or_default();
                out.push_str(&fill(&text.replace('#', v), params));
            }
            Some(v) => out.push_str(v),
        }
        i = j + 1;
    }
    out
}

/// [`normalize`], keeping a [`CLIENT`] path in the client's folder (its
/// `..` never climbs out of it).
pub fn norm(path: &str) -> String {
    match path.strip_prefix(CLIENT) {
        Some(rest) => format!("{CLIENT}{}", normalize(rest)),
        None => normalize(path),
    }
}

/// `a/b/../c` as `a/c`.
pub fn normalize(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            p => out.push(p),
        }
    }
    out.join("/")
}

/// Every `.lang` of en-US: `file.key = text` (the file's path below the
/// language folder, dots for slashes, is the key's prefix).
fn read_lang(pack: &Pack) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for base in ["Common/Languages/en-US", "Server/Languages/en-US"] {
        let names: Vec<String> = pack
            .list(base, ".lang")
            .into_iter()
            .map(str::to_owned)
            .collect();
        for n in names {
            let Ok(bytes) = pack.read(&n) else { continue };
            let prefix = n[base.len() + 1..n.len() - ".lang".len()].replace('/', ".");
            let text = String::from_utf8_lossy(&bytes);
            let mut lines = text.lines().peekable();
            while let Some(line) = lines.next() {
                let line = line.trim_start_matches('\u{feff}').trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let Some((k, v)) = line.split_once('=') else {
                    continue;
                };
                let mut v = v.trim().to_owned();
                // A line ending in `\` goes on.
                while v.ends_with('\\') {
                    v.pop();
                    v.push('\n');
                    match lines.next() {
                        Some(l) => v.push_str(l.trim()),
                        None => break,
                    }
                }
                out.insert(format!("{prefix}.{}", k.trim()), v);
            }
        }
    }
    out
}

// ---- the picture sheet ----

/// Width and height of the sheet the documents' pictures go in.
pub const SHEET: u32 = 2048;
/// Pictures wider or taller than this go in scaled down.
const BIG: u32 = 640;
/// Added to the u coordinate of a vertex that samples it (`shader.wgsl`).
pub const SHEET_U: f32 = 4.0;

/// A picture in the sheet: its corners (u offset by [`SHEET_U`]), its size
/// in interface units, and texels per unit (2 for an `@2x` file).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pic {
    pub a: [f32; 2],
    pub b: [f32; 2],
    pub w: f32,
    pub h: f32,
    pub density: f32,
}

struct Sheet {
    px: Vec<u8>,
    version: u64,
    at: HashMap<String, Option<Pic>>,
    /// Shelf packing: the current row's top, its height, the next x.
    row_y: u32,
    row_h: u32,
    x: u32,
}

static SHEET_DATA: Mutex<Option<Sheet>> = Mutex::new(None);

fn sheet() -> MutexGuard<'static, Option<Sheet>> {
    let mut g = SHEET_DATA.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(|| Sheet {
        px: vec![0; (SHEET * SHEET * 4) as usize],
        version: 1,
        at: HashMap::new(),
        row_y: 0,
        row_h: 0,
        x: 0,
    });
    g
}

/// Gives `f` the sheet's version and pixels (the renderer uploads them when
/// the version changed).
pub fn with_sheet<R>(f: impl FnOnce(u64, &[u8]) -> R) -> R {
    let g = sheet();
    let s = g.as_ref().unwrap();
    f(s.version, &s.px)
}

/// Reads `path` (under [`ROOT`]; its `@2x` file when there is one) into the
/// sheet once.
fn picture(pack: Option<&Pack>, client: Option<&std::path::Path>, path: &str) -> Option<Pic> {
    // A leading `/` names a file from the top of the assets; `@client/`
    // one of the client's own.
    let (root, path) = match path.strip_prefix('/') {
        Some(p) => ("", normalize(p)),
        None if path.starts_with(CLIENT) => ("", norm(path)),
        None => (ROOT, normalize(path)),
    };
    let key = format!("{root}{path}");
    if let Some(p) = sheet().as_ref().unwrap().at.get(&key) {
        return *p;
    }
    let stem = path.strip_suffix(".png").unwrap_or(&path);
    let found = [
        (format!("{root}{stem}@2x.png"), 2.0),
        (format!("{root}{path}"), 1.0),
    ]
    .into_iter()
    .find_map(|(p, d)| read_file(pack, client, &p).map(|b| (b, d)));
    let pic = found.and_then(|(bytes, density)| {
        let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
        // A screen-sized picture (the damage flash, the low-health
        // vignette: soft all over) goes in smaller, at the same size in
        // units, so it leaves the sheet room.
        let (w, h) = img.dimensions();
        if w > BIG || h > BIG {
            let k = (w.max(h) as f32 / BIG as f32).ceil() as u32;
            let small = image::imageops::resize(
                &img,
                (w / k).max(1),
                (h / k).max(1),
                image::imageops::FilterType::Triangle,
            );
            return place(&key, &small, density / k as f32);
        }
        place(&key, &img, density)
    });
    if pic.is_none() {
        log::debug!("interface picture {key} not found");
        sheet().as_mut().unwrap().at.insert(key, None);
    }
    pic
}

fn place(path: &str, img: &image::RgbaImage, density: f32) -> Option<Pic> {
    let (w, h) = img.dimensions();
    let mut g = sheet();
    let s = g.as_mut().unwrap();
    if w + 2 > SHEET || h + 2 > SHEET {
        return None;
    }
    if s.x + w + 2 > SHEET {
        s.row_y += s.row_h;
        s.row_h = 0;
        s.x = 0;
    }
    if s.row_y + h + 2 > SHEET {
        log::warn!("the interface picture sheet is full ({path} left out)");
        return None;
    }
    let (x0, y0) = (s.x + 1, s.row_y + 1);
    // The picture with its edge repeated one texel around (no bleeding).
    for y in 0..h + 2 {
        for x in 0..w + 2 {
            let sx = x.saturating_sub(1).min(w - 1);
            let sy = y.saturating_sub(1).min(h - 1);
            let p = img.get_pixel(sx, sy).0;
            let o = (((y0 + y - 1) * SHEET + (x0 + x - 1)) * 4) as usize;
            s.px[o..o + 4].copy_from_slice(&p);
        }
    }
    s.x += w + 2;
    s.row_h = s.row_h.max(h + 2);
    s.version += 1;
    let sz = SHEET as f32;
    let pic = Pic {
        a: [SHEET_U + x0 as f32 / sz, y0 as f32 / sz],
        b: [SHEET_U + (x0 + w) as f32 / sz, (y0 + h) as f32 / sz],
        w: w as f32 / density,
        h: h as f32 / density,
        density,
    };
    s.at.insert(path.to_owned(), Some(pic));
    Some(pic)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_fill_in_their_forms() {
        let p = vec![
            ("quantity".to_string(), "3".to_string()),
            ("item".to_string(), "Stick".to_string()),
        ];
        assert_eq!(
            fill("Received {quantity, number} of {item}", &p),
            "Received 3 of Stick"
        );
        assert_eq!(
            fill("{quantity, plural, one {# item} other {# items}} left", &p),
            "3 items left"
        );
        assert_eq!(fill("{missing}", &p), "{missing}");
    }

    #[test]
    fn paths_resolve_their_parents() {
        assert_eq!(normalize("Pages/../Common.ui"), "Common.ui");
        assert_eq!(normalize("Pages/./a/../../Common/X.png"), "Common/X.png");
    }

    #[test]
    fn pictures_pack_side_by_side() {
        let img = image::RgbaImage::from_pixel(10, 4, image::Rgba([1, 2, 3, 255]));
        let a = place("test/a", &img, 2.0).unwrap();
        let b = place("test/b", &img, 1.0).unwrap();
        assert_eq!((a.w, a.h), (5.0, 2.0));
        assert!(b.a[0] > a.a[0] || b.a[1] > a.a[1]);
        assert!(a.a[0] >= SHEET_U && a.b[0] <= SHEET_U + 1.0);
    }
}

#[cfg(test)]
mod client_tests {
    use super::*;

    /// A client `Data` folder in a fresh temporary directory, holding a
    /// common document and a HUD document that imports it.
    fn client_folder() -> std::path::PathBuf {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("aerie-client-data-{n}"));
        let ui = dir.join("Game/Interface");
        std::fs::create_dir_all(ui.join("InGame/Hud")).unwrap();
        std::fs::write(
            ui.join("Common.ui"),
            "@Plate = Group { Anchor: (Width: 10); };",
        )
        .unwrap();
        std::fs::write(
            ui.join("InGame/Hud/Hotbar.ui"),
            "$C = \"../../Common.ui\";\nGroup #Hotbar { $C.@Plate #Slot { } }",
        )
        .unwrap();
        dir
    }

    #[test]
    fn the_clients_documents_come_from_its_folder_with_their_imports() {
        let dir = client_folder();
        let lib = Library::new(None).with_client(Some(dir.clone()));
        assert!(lib.has_client());
        let d = lib
            .doc("@client/InGame/Hud/Hotbar.ui")
            .expect("the HUD document");
        assert_eq!(d.path, "@client/InGame/Hud/Hotbar.ui");
        assert!(
            d.imports.contains_key("C"),
            "Common.ui imported from the client's folder"
        );
        // Without the folder, nothing.
        assert!(
            Library::new(None)
                .doc("@client/InGame/Hud/Hotbar.ui")
                .is_none()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_client_path_never_climbs_out_of_its_folder() {
        assert_eq!(
            norm("@client/InGame/Hud/../../Common.ui"),
            "@client/Common.ui"
        );
        assert_eq!(norm("@client/../../x.ui"), "@client/x.ui");
        assert_eq!(norm("Pages/../Common.ui"), "Common.ui");
    }
}
