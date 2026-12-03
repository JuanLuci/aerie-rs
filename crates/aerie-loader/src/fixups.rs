//! Chained fixups (`LC_DYLD_CHAINED_FIXUPS`): the image's imports and the
//! chains of pointers in its data that must be rebased or bound to them.
//! The layouts are the public ones of Apple's `mach-o/fixup-chains.h`.

use crate::macho::{Bytes, Error, Image, Result};

/// Library ordinals with a special meaning.
pub const ORDINAL_SELF: i32 = 0;
pub const ORDINAL_MAIN: i32 = -1;
pub const ORDINAL_FLAT: i32 = -2;
pub const ORDINAL_WEAK: i32 = -3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    /// 1-based index into the image's dylibs, or one of `ORDINAL_*`.
    pub ordinal: i32,
    pub name: String,
    pub weak: bool,
    pub addend: i64,
}

/// One pointer slot to fix, by its offset from the image base.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fixup {
    /// Store base + `target` (an offset from the image base), with `high8`
    /// in the top byte.
    Rebase { at: u64, target: u64, high8: u8 },
    /// Store the address of import `import`, plus `addend`.
    Bind { at: u64, import: u32, addend: i64 },
}

#[derive(Debug, Default)]
pub struct Fixups {
    pub imports: Vec<Import>,
    pub fixups: Vec<Fixup>,
    /// The pointer formats met (by `DYLD_CHAINED_PTR_*` value).
    pub formats: Vec<u16>,
}

const PTR_64: u16 = 2;
const PTR_64_OFFSET: u16 = 6;

impl Fixups {
    pub fn read(img: &Image) -> Result<Fixups> {
        let Some(blob) = img.chained_fixups else {
            return crate::opcodes::read(img);
        };
        let raw = img.blob(blob)?;
        let b = Bytes(raw);
        let version = b.u32(0)?;
        if version != 0 {
            return Err(Error(format!("chained fixups version {version}")));
        }
        let starts = b.u32(4)? as usize;
        let imports_at = b.u32(8)? as usize;
        let symbols_at = b.u32(12)? as usize;
        let count = b.u32(16)? as usize;
        let format = b.u32(20)?;
        let compressed = b.u32(24)?;
        if compressed != 0 {
            return Err(Error("compressed import names are not handled".into()));
        }
        let mut out = Fixups::default();
        for k in 0..count {
            let (ordinal, weak, name, addend) = match format {
                // DYLD_CHAINED_IMPORT: lib_ordinal 8, weak 1, name_offset 23.
                1 => {
                    let v = b.u32(imports_at + 4 * k)?;
                    (sign8(v & 0xff), v >> 8 & 1 == 1, v >> 9, 0)
                }
                // DYLD_CHAINED_IMPORT_ADDEND: the same and an i32 addend.
                2 => {
                    let v = b.u32(imports_at + 8 * k)?;
                    let a = b.u32(imports_at + 8 * k + 4)? as i32 as i64;
                    (sign8(v & 0xff), v >> 8 & 1 == 1, v >> 9, a)
                }
                // DYLD_CHAINED_IMPORT_ADDEND64: lib_ordinal 16, weak 1,
                // reserved 15, name_offset 32; then a u64 addend.
                3 => {
                    let v = b.u64(imports_at + 16 * k)?;
                    let a = b.u64(imports_at + 16 * k + 8)? as i64;
                    let o = (v & 0xffff) as u16 as i16 as i32;
                    let o = if o < -3 { o & 0xffff } else { o };
                    (o, v >> 16 & 1 == 1, (v >> 32) as u32, a)
                }
                f => return Err(Error(format!("import format {f} is not handled"))),
            };
            out.imports.push(Import {
                ordinal,
                name: b.cstr(symbols_at + name as usize)?.to_owned(),
                weak,
                addend,
            });
        }
        // The chains, segment by segment, page by page.
        let segs = b.u32(starts)? as usize;
        let base = img.base();
        for s in 0..segs {
            let info = b.u32(starts + 4 + 4 * s)? as usize;
            if info == 0 {
                continue;
            }
            let at = starts + info;
            let page_size = b.u16(at + 4)? as u64;
            let format = b.u16(at + 6)?;
            let seg_offset = b.u64(at + 8)?;
            let pages = b.u16(at + 20)? as usize;
            if format != PTR_64 && format != PTR_64_OFFSET {
                return Err(Error(format!("pointer format {format} is not handled")));
            }
            if !out.formats.contains(&format) {
                out.formats.push(format);
            }
            let seg = img
                .segments
                .iter()
                .find(|g| g.vmaddr.checked_sub(base) == Some(seg_offset))
                .ok_or_else(|| Error(format!("no segment at offset {seg_offset:#x}")))?;
            for p in 0..pages {
                let first = b.u16(at + 22 + 2 * p)?;
                if first == 0xffff {
                    continue;
                }
                let mut off = seg_offset + p as u64 * page_size + first as u64;
                loop {
                    let file = seg.fileoff + (off - seg_offset);
                    let raw = Bytes(img.data).u64(file as usize)?;
                    out.fixups.push(decode(raw, off, format, base));
                    let next = raw >> 51 & 0xfff;
                    if next == 0 {
                        break;
                    }
                    off += next * 4;
                }
            }
        }
        Ok(out)
    }

    /// The imports' names by the dylib they come from (its short name,
    /// or `<flat>` and the like for the special ordinals).
    pub fn by_dylib<'a>(&'a self, img: &'a Image) -> Vec<(&'a str, &'a Import)> {
        self.imports
            .iter()
            .map(|i| {
                let lib = match i.ordinal {
                    ORDINAL_SELF => "<self>",
                    ORDINAL_MAIN => "<main>",
                    ORDINAL_FLAT => "<flat>",
                    ORDINAL_WEAK => "<weak>",
                    k => img
                        .dylibs
                        .get(k as usize - 1)
                        .map_or("<bad ordinal>", |d| d.short()),
                };
                (lib, i)
            })
            .collect()
    }
}

/// An 8-bit ordinal: 0xfd..0xff are the special negative ones.
fn sign8(v: u32) -> i32 {
    if v >= 0xfd {
        v as i32 - 0x100
    } else {
        v as i32
    }
}

/// One `dyld_chained_ptr_64_*` slot at `at` (from the image base).
fn decode(raw: u64, at: u64, format: u16, base: u64) -> Fixup {
    if raw >> 63 == 1 {
        // bind: ordinal 24, addend 8 (signed), reserved 19, next 12, bind 1.
        Fixup::Bind {
            at,
            import: (raw & 0xff_ffff) as u32,
            addend: (raw >> 24 & 0xff) as u8 as i8 as i64,
        }
    } else {
        // rebase: target 36, high8 8, reserved 7, next 12, bind 1. The
        // target is a vm address (PTR_64) or an offset (PTR_64_OFFSET).
        let target = raw & 0xf_ffff_ffff;
        let target = if format == PTR_64 {
            target - base
        } else {
            target
        };
        Fixup::Rebase {
            at,
            target,
            high8: (raw >> 36 & 0xff) as u8,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_binds_and_rebases() {
        // Import 2, addend 0, last in its chain.
        assert_eq!(
            decode(0x8000_0000_0000_0002, 0x10, PTR_64, 0x1_0000_0000),
            Fixup::Bind {
                at: 0x10,
                import: 2,
                addend: 0
            }
        );
        // A vm-address rebase with a next link and a tag byte.
        let raw = 0x1_0000_4000u64 | 0xab << 36 | 3 << 51;
        assert_eq!(
            decode(raw, 0x20, PTR_64, 0x1_0000_0000),
            Fixup::Rebase {
                at: 0x20,
                target: 0x4000,
                high8: 0xab
            }
        );
        assert_eq!(sign8(0xff), -1);
        assert_eq!(sign8(0xfe), -2);
        assert_eq!(sign8(5), 5);
    }
}
