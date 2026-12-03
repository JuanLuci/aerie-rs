//! Putting an image in memory: its segments at their addresses (at the
//! preferred base when free, else slid), its chained fixups applied, each
//! segment given its protection.

use crate::fixups::{Fixup, Fixups};
use crate::macho::{Error, Image, Result};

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
    // anywhere otherwise.
    let base = unsafe {
        let want = linked_base as *mut libc::c_void;
        let mut p = libc::mmap(
            want,
            span as usize,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
            -1,
            0,
        );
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
    #[cfg(target_arch = "aarch64")]
    unsafe {
        unsafe extern "C" {
            fn __clear_cache(start: *mut libc::c_char, end: *mut libc::c_char);
        }
        __clear_cache(start as *mut _, (start + len) as *mut _);
    }
    #[cfg(not(target_arch = "aarch64"))]
    let _ = (start, len);
}
