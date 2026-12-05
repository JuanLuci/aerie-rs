//! Putting an image in memory: its segments at their addresses (at the
//! preferred base when free, else slid), its chained fixups applied, each
//! segment given its protection.

use crate::fixups::{Fixup, Fixups};
use crate::macho::{Error, Image, Result};

/// Linux's MAP_FIXED_NOREPLACE (4.17+); bionic's libc crate does not export it.
const MAP_FIXED_NOREPLACE: i32 = 0x100000;

/// An image in memory.
pub struct Mapped {
    /// Where its base landed.
    pub base: u64,
    /// The address space it holds, from `base`.
    pub span: u64,
    /// The image's base as linked (addresses in it are relative to this).
    pub linked_base: u64,
}

impl Mapped {
    /// An address of the image as linked, where it is now.
    pub fn addr(&self, linked: u64) -> u64 {
        linked - self.linked_base + self.base
    }
}

const PAGE: u64 = 0x4000;

fn round_up(v: u64) -> u64 {
    v.div_ceil(PAGE) * PAGE
}

/// Maps `img`, binds import `k` to `resolve(k)` and rebases the rest.
pub fn map(
    img: &Image,
    fx: &Fixups,
    mut resolve: impl FnMut(usize) -> Result<u64>,
) -> Result<Mapped> {
    let linked_base = img.base();
    let span = round_up(img.span());
    // The preferred place first (no relocation of what a hint misses),
    // anywhere otherwise. A library linked at 0 has no preference (and
    // under qemu, address 0 can actually be granted).
    let base = unsafe {
        let want = linked_base as *mut libc::c_void;
        let mut p = if linked_base == 0 {
            libc::MAP_FAILED
        } else {
            libc::mmap(
                want,
                span as usize,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | MAP_FIXED_NOREPLACE,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            p = libc::mmap(
                std::ptr::null_mut(),
                span as usize,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            );
        }
        if p == libc::MAP_FAILED {
            return Err(Error(format!(
                "no room for {span:#x} bytes: {}",
                std::io::Error::last_os_error()
            )));
        }
        p as u64
    };
    let m = Mapped {
        base,
        span,
        linked_base,
    };
    // The file's bytes; the rest of each segment stays zero.
    for s in &img.segments {
        if s.filesize == 0 || s.vmaddr < linked_base {
            continue;
        }
        let from = img
            .data
            .get(s.fileoff as usize..(s.fileoff + s.filesize) as usize)
            .ok_or_else(|| Error(format!("segment {} is past the end of the file", s.name)))?;
        unsafe {
            std::ptr::copy_nonoverlapping(from.as_ptr(), m.addr(s.vmaddr) as *mut u8, from.len());
        }
    }
    let mut bound = vec![None; fx.imports.len()];
    for f in &fx.fixups {
        let (at, value) = match *f {
            Fixup::Rebase { at, target, high8 } => (at, base + target | (high8 as u64) << 56),
            Fixup::Bind { at, import, addend } => {
                let k = import as usize;
                let to = match bound.get(k).copied().flatten() {
                    Some(a) => a,
                    None => {
                        let a = resolve(k)?;
                        if let Some(slot) = bound.get_mut(k) {
                            *slot = Some(a);
                        }
                        a
                    }
                };
                let addend = addend + fx.imports.get(k).map_or(0, |i| i.addend);
                (at, to.wrapping_add(addend as u64))
            }
        };
        unsafe { ((base + at) as *mut u64).write_unaligned(value) };
    }
    // Protections last: read-only and code pages after they are written.
    for s in &img.segments {
        if s.vmaddr < linked_base || s.vmsize == 0 {
            continue;
        }
        let mut prot = 0;
        if s.initprot & 1 != 0 {
            prot |= libc::PROT_READ;
        }
        if s.initprot & 2 != 0 {
            prot |= libc::PROT_WRITE;
        }
        if s.initprot & 4 != 0 {
            prot |= libc::PROT_EXEC;
        }
        let r = unsafe {
            libc::mprotect(
                m.addr(s.vmaddr) as *mut libc::c_void,
                round_up(s.vmsize) as usize,
                prot,
            )
        };
        if r != 0 {
            return Err(Error(format!(
                "protecting {}: {}",
                s.name,
                std::io::Error::last_os_error()
            )));
        }
    }
    clear_icache(base, span);
    Ok(m)
}

/// New code must be seen by the instruction cache (arm64 does not keep
/// them in step).
pub fn clear_icache(start: u64, len: u64) {
    // Done inline (what compiler-rt's __clear_cache does), since Android's
    // NDK does not link compiler-rt's builtins into a Rust binary.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        if len == 0 {
            return;
        }
        let ctr: u64;
        std::arch::asm!("mrs {}, ctr_el0", out(reg) ctr);
        let dline = 4u64 << ((ctr >> 16) & 15);
        let iline = 4u64 << (ctr & 15);
        let end = start + len;
        let mut a = start & !(dline - 1);
        while a < end {
            std::arch::asm!("dc cvau, {}", in(reg) a);
            a += dline;
        }
        std::arch::asm!("dsb ish");
        let mut a = start & !(iline - 1);
        while a < end {
            std::arch::asm!("ic ivau, {}", in(reg) a);
            a += iline;
        }
        std::arch::asm!("dsb ish", "isb");
    }
    #[cfg(not(target_arch = "aarch64"))]
    let _ = (start, len);
}

/// The image's initializers, in order, as dyld runs them before `main`:
/// offsets from the image's start (`__init_offsets`) or pointers, already
/// fixed (`__mod_init_func`).
pub fn initializers(img: &Image, m: &Mapped) -> Vec<u64> {
    const S_MOD_INIT_FUNC_POINTERS: u32 = 0x9;
    const S_INIT_FUNC_OFFSETS: u32 = 0x16;
    let mut out = Vec::new();
    for s in img.segments.iter().flat_map(|s| s.sections.iter()) {
        let at = m.addr(s.addr);
        match s.flags & 0xff {
            S_INIT_FUNC_OFFSETS => {
                for k in 0..s.size / 4 {
                    let off = unsafe { ((at + 4 * k) as *const u32).read_unaligned() } as u64;
                    out.push(m.base + off);
                }
            }
            S_MOD_INIT_FUNC_POINTERS => {
                for k in 0..s.size / 8 {
                    out.push(unsafe { ((at + 8 * k) as *const u64).read_unaligned() });
                }
            }
            _ => {}
        }
    }
    out
}

/// For development under qemu 8.2, whose `LDAPUR` with a negative offset
/// reads the wrong place: rewrites every `LDAPUR*`/`STLUR*` in the image's
/// code sections as the plain unscaled `LDUR*`/`STUR*`. On an x86 host,
/// qemu gives plain loads acquire ordering anyway, so nothing else changes.
/// Never used on a phone. Returns how many instructions were rewritten.
pub fn qemu_rcpc_workaround(img: &Image, m: &Mapped) -> usize {
    let mut n = 0;
    for s in img.segments.iter().flat_map(|s| s.sections.iter()) {
        // Code sections only (pure instructions or some instructions).
        if s.flags & 0x8000_0400 == 0 {
            continue;
        }
        let at = m.addr(s.addr);
        let words = (s.size / 4) as usize;
        unsafe {
            if libc::mprotect(
                (at & !0x3fff) as *mut libc::c_void,
                ((at + s.size + 0x3fff) & !0x3fff) as usize - (at & !0x3fff) as usize,
                libc::PROT_READ | libc::PROT_WRITE,
            ) != 0
            {
                continue;
            }
            for k in 0..words {
                let p = (at + 4 * k as u64) as *mut u32;
                let w = p.read();
                // size 011001 opc 0 imm9 00 Rn Rt -> size 111000 opc 0 imm9 00 Rn Rt
                if w & 0x3f20_0c00 == 0x1900_0000 {
                    p.write((w & !0x3f00_0000) | 0x3800_0000);
                    n += 1;
                }
            }
            libc::mprotect(
                (at & !0x3fff) as *mut libc::c_void,
                ((at + s.size + 0x3fff) & !0x3fff) as usize - (at & !0x3fff) as usize,
                libc::PROT_READ | libc::PROT_EXEC,
            );
        }
        clear_icache(at, s.size);
    }
    n
}
