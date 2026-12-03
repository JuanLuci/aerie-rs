//! Old-style fixups (`LC_DYLD_INFO`): the rebase and bind opcode streams,
//! read into the same `Fixups` the chained format gives, and export tries
//! (the same layout in both formats). The layouts are the public ones of
//! Apple's `mach-o/loader.h`.

use std::collections::HashMap;

use crate::fixups::{Fixup, Fixups, Import};
use crate::macho::{Blob, Bytes, Error, Image, Result};

/// A cursor over one opcode stream.
struct Stream<'a> {
    b: &'a [u8],
    at: usize,
}

impl Stream<'_> {
    fn done(&self) -> bool {
        self.at >= self.b.len()
    }
    fn byte(&mut self) -> Result<u8> {
        let v = *self
            .b
            .get(self.at)
            .ok_or_else(|| Error("opcode stream ends early".into()))?;
        self.at += 1;
        Ok(v)
    }
    fn uleb(&mut self) -> Result<u64> {
        let (v, n) = uleb(self.b, self.at)?;
        self.at += n;
        Ok(v)
    }
    fn sleb(&mut self) -> Result<i64> {
        let mut v = 0i64;
        let mut shift = 0;
        loop {
            let byte = self.byte()?;
            v |= ((byte & 0x7f) as i64) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                if shift < 64 && byte & 0x40 != 0 {
                    v |= -1i64 << shift;
                }
                return Ok(v);
            }
        }
    }
    fn cstr(&mut self) -> Result<String> {
        let rest = &self.b[self.at.min(self.b.len())..];
        let end = rest
            .iter()
            .position(|c| *c == 0)
            .ok_or_else(|| Error("symbol name runs past the stream".into()))?;
        self.at += end + 1;
        Ok(String::from_utf8_lossy(&rest[..end]).into_owned())
    }
}

/// An unsigned LEB128 at `at`: its value and length.
pub fn uleb(b: &[u8], at: usize) -> Result<(u64, usize)> {
    let mut v = 0u64;
    let mut shift = 0;
    let mut n = 0;
    loop {
        let byte = *b
            .get(at + n)
            .ok_or_else(|| Error("number runs past the end".into()))?;
        n += 1;
        if shift < 64 {
            v |= ((byte & 0x7f) as u64) << shift;
        }
        shift += 7;
        if byte & 0x80 == 0 {
            return Ok((v, n));
        }
    }
}

/// Where segment `seg` (by load-command index) plus `off` is, from the
/// image's base.
fn place(img: &Image, seg: usize, off: u64) -> Result<u64> {
    let s = img
        .segments
        .get(seg)
        .ok_or_else(|| Error(format!("segment index {seg} is out of range")))?;
    Ok(s.vmaddr + off - img.base())
}

/// The pointer stored in the file at `at` (from the image base).
fn stored(img: &Image, at: u64) -> Result<u64> {
    let vm = img.base() + at;
    let s = img
        .segments
        .iter()
        .find(|s| s.vmaddr <= vm && vm < s.vmaddr + s.filesize.max(1))
        .ok_or_else(|| Error(format!("no file bytes at {vm:#x}")))?;
    Bytes(img.data).u64((s.fileoff + vm - s.vmaddr) as usize)
}

/// Reads the image's old-style fixups (empty when it has none).
pub fn read(img: &Image) -> Result<Fixups> {
    let mut out = Fixups::default();
    let Some(info) = img.dyld_info else {
        return Ok(out);
    };
    let base = img.base();
    let blob = |b: Blob| -> Result<&[u8]> { if b.size == 0 { Ok(&[]) } else { img.blob(b) } };
    // Rebases.
    let mut s = Stream {
        b: blob(info.rebase)?,
        at: 0,
    };
    let mut addr = 0u64;
    let rebase = |at: u64, out: &mut Fixups| -> Result<()> {
        let value = stored(img, at)?;
        out.fixups.push(Fixup::Rebase {
            at,
            target: value.wrapping_sub(base),
            high8: 0,
        });
        Ok(())
    };
    while !s.done() {
        let op = s.byte()?;
        let imm = (op & 0x0f) as u64;
        match op & 0xf0 {
            0x00 => break,
            0x10 => {}
            0x20 => addr = place(img, imm as usize, s.uleb()?)?,
            0x30 => addr = addr.wrapping_add(s.uleb()?),
            0x40 => addr += imm * 8,
            0x50 => {
                for _ in 0..imm {
                    rebase(addr, &mut out)?;
                    addr += 8;
                }
            }
            0x60 => {
                for _ in 0..s.uleb()? {
                    rebase(addr, &mut out)?;
                    addr += 8;
                }
            }
            0x70 => {
                rebase(addr, &mut out)?;
                addr = addr.wrapping_add(s.uleb()? + 8);
            }
            0x80 => {
                let (count, skip) = (s.uleb()?, s.uleb()?);
                for _ in 0..count {
                    rebase(addr, &mut out)?;
                    addr = addr.wrapping_add(skip + 8);
                }
            }
            o => return Err(Error(format!("rebase opcode {o:#x}"))),
        }
    }
    // Binds, then lazy binds (bound now: nothing is resolved on first call).
    // Weak binds are left out: each slot they name already points at the
    // image's own definition through a rebase.
    let mut index: HashMap<(i32, String), u32> = HashMap::new();
    for (stream, lazy) in [(info.bind, false), (info.lazy_bind, true)] {
        let mut s = Stream {
            b: blob(stream)?,
            at: 0,
        };
        let (mut ordinal, mut name, mut weak, mut addend, mut addr) =
            (0i32, String::new(), false, 0i64, 0u64);
        let mut bind =
            |at: u64, ordinal: i32, name: &str, weak: bool, addend: i64, out: &mut Fixups| {
                let next = out.imports.len() as u32;
                let k = *index.entry((ordinal, name.to_owned())).or_insert_with(|| {
                    out.imports.push(Import {
                        ordinal,
                        name: name.to_owned(),
                        weak,
                        addend: 0,
                    });
                    next
                });
                out.fixups.push(Fixup::Bind {
                    at,
                    import: k,
                    addend,
                });
            };
        while !s.done() {
            let op = s.byte()?;
            let imm = (op & 0x0f) as u64;
            match op & 0xf0 {
                // In the lazy stream DONE ends one entry, not the stream.
                0x00 if lazy => {}
                0x00 => break,
                0x10 => ordinal = imm as i32,
                0x20 => ordinal = s.uleb()? as i32,
                0x30 => {
                    ordinal = if imm == 0 {
                        0
                    } else {
                        (imm as u8 | 0xf0) as i8 as i32
                    }
                }
                0x40 => {
                    weak = imm & 1 != 0;
                    name = s.cstr()?;
                }
                0x50 => {}
                0x60 => addend = s.sleb()?,
                0x70 => addr = place(img, imm as usize, s.uleb()?)?,
                0x80 => addr = addr.wrapping_add(s.uleb()?),
                0x90 => {
                    bind(addr, ordinal, &name, weak, addend, &mut out);
                    addr += 8;
                }
                0xa0 => {
                    bind(addr, ordinal, &name, weak, addend, &mut out);
                    addr = addr.wrapping_add(s.uleb()? + 8);
                }
                0xb0 => {
                    bind(addr, ordinal, &name, weak, addend, &mut out);
                    addr += imm * 8 + 8;
                }
                0xc0 => {
                    let (count, skip) = (s.uleb()?, s.uleb()?);
                    for _ in 0..count {
                        bind(addr, ordinal, &name, weak, addend, &mut out);
                        addr = addr.wrapping_add(skip + 8);
                    }
                }
                o => return Err(Error(format!("bind opcode {o:#x}"))),
            }
        }
    }
    Ok(out)
}

/// One name an image exports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Export {
    /// Defined here, at this offset from the image base.
    Here(u64),
    /// Defined by dylib `ordinal` of this image, under `name` (empty: the
    /// same name).
    Reexport { ordinal: u64, name: String },
}

/// The names an export trie holds.
pub fn exports(trie: &[u8]) -> Result<Vec<(String, Export)>> {
    let mut out = Vec::new();
    let mut todo = vec![(0usize, String::new())];
    let mut seen = 0;
    while let Some((node, prefix)) = todo.pop() {
        seen += 1;
        if seen > 1 << 22 {
            return Err(Error("export trie loops".into()));
        }
        let (size, n) = uleb(trie, node)?;
        let mut at = node + n;
        if size > 0 {
            let (flags, n) = uleb(trie, at)?;
            let p = at + n;
            if flags & 0x08 != 0 {
                let (ordinal, n) = uleb(trie, p)?;
                let name = Bytes(trie).cstr(p + n)?.to_owned();
                out.push((prefix.clone(), Export::Reexport { ordinal, name }));
            } else {
                let (addr, _) = uleb(trie, p)?;
                out.push((prefix.clone(), Export::Here(addr)));
            }
            at += size as usize;
        }
        let children = *trie
            .get(at)
            .ok_or_else(|| Error("export trie node past the end".into()))?;
        at += 1;
        for _ in 0..children {
            let edge = Bytes(trie).cstr(at)?.to_owned();
            at += edge.len() + 1;
            let (child, n) = uleb(trie, at)?;
            at += n;
            todo.push((child as usize, format!("{prefix}{edge}")));
        }
    }
    Ok(out)
}

/// The export trie of an image, whichever command holds it.
pub fn image_exports(img: &Image) -> Result<Vec<(String, Export)>> {
    let blob = img
        .exports_trie
        .or(img.dyld_info.map(|d| d.export))
        .filter(|b| b.size > 0);
    match blob {
        Some(b) => exports(img.blob(b)?),
        None => Ok(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_leb128() {
        assert_eq!(uleb(&[0xe5, 0x8e, 0x26], 0).unwrap(), (624_485, 3));
        let mut s = Stream {
            b: &[0xc0, 0xbb, 0x78],
            at: 0,
        };
        assert_eq!(s.sleb().unwrap(), -123_456);
    }

    #[test]
    fn walks_an_export_trie() {
        // root: no export, 2 children "_a" -> node A, "_b" -> node B.
        // A: export flags 0, address 0x10, no children.
        // B: re-export from dylib 2 as "_c", no children.
        let mut t = vec![0u8, 2];
        t.extend_from_slice(b"_a\0");
        let a_at = t.len();
        t.push(0);
        t.extend_from_slice(b"_b\0");
        let b_at = t.len();
        t.push(0);
        let a = t.len();
        t.extend_from_slice(&[2, 0, 0x10, 0]);
        let b = t.len();
        t.extend_from_slice(&[5, 0x08, 2, b'_', b'c', 0, 0]);
        t[a_at] = a as u8;
        t[b_at] = b as u8;
        let mut e = exports(&t).unwrap();
        e.sort_by(|x, y| x.0.cmp(&y.0));
        assert_eq!(e[0], ("_a".into(), Export::Here(0x10)));
        assert_eq!(
            e[1],
            (
                "_b".into(),
                Export::Reexport {
                    ordinal: 2,
                    name: "_c".into()
                }
            )
        );
    }
}
