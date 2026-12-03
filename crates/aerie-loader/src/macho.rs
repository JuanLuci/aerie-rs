//! Reading a 64-bit Mach-O image (the macOS arm64 game client and the
//! libraries it ships with): its segments, the libraries it links, its
//! entry point and where its fixups and exports are. The layouts are the
//! public ones of Apple's `mach-o/loader.h`.

use std::fmt;

pub const MH_MAGIC_64: u32 = 0xfeed_facf;
pub const CPU_TYPE_ARM64: u32 = 0x0100_000c;
pub const MH_EXECUTE: u32 = 2;
pub const MH_DYLIB: u32 = 6;

const LC_REQ_DYLD: u32 = 0x8000_0000;
const LC_SEGMENT_64: u32 = 0x19;
const LC_LOAD_DYLIB: u32 = 0xc;
const LC_ID_DYLIB: u32 = 0xd;
const LC_LOAD_WEAK_DYLIB: u32 = 0x18 | LC_REQ_DYLD;
const LC_REEXPORT_DYLIB: u32 = 0x1f | LC_REQ_DYLD;
const LC_LAZY_LOAD_DYLIB: u32 = 0x20;
const LC_LOAD_UPWARD_DYLIB: u32 = 0x23 | LC_REQ_DYLD;
const LC_MAIN: u32 = 0x28 | LC_REQ_DYLD;
const LC_DYLD_EXPORTS_TRIE: u32 = 0x33 | LC_REQ_DYLD;
const LC_DYLD_CHAINED_FIXUPS: u32 = 0x34 | LC_REQ_DYLD;
const LC_DYLD_INFO_ONLY: u32 = 0x22 | LC_REQ_DYLD;
const LC_DYLD_INFO: u32 = 0x22;

#[derive(Debug)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

fn bad<T>(what: impl Into<String>) -> Result<T> {
    Err(Error(what.into()))
}

/// Little-endian reads that fail instead of panicking past the end.
pub(crate) struct Bytes<'a>(pub &'a [u8]);

impl Bytes<'_> {
    pub fn u16(&self, at: usize) -> Result<u16> {
        self.take::<2>(at).map(u16::from_le_bytes)
    }
    pub fn u32(&self, at: usize) -> Result<u32> {
        self.take::<4>(at).map(u32::from_le_bytes)
    }
    pub fn u64(&self, at: usize) -> Result<u64> {
        self.take::<8>(at).map(u64::from_le_bytes)
    }
    fn take<const N: usize>(&self, at: usize) -> Result<[u8; N]> {
        at.checked_add(N)
            .and_then(|end| self.0.get(at..end))
            .map(|s| s.try_into().unwrap())
            .ok_or_else(|| Error(format!("read of {N} bytes at {at:#x} is past the end")))
    }
    /// A NUL-ended string at `at`.
    pub fn cstr(&self, at: usize) -> Result<&str> {
        let rest = self
            .0
            .get(at..)
            .ok_or_else(|| Error(format!("string at {at:#x} is past the end")))?;
        let end = rest.iter().position(|b| *b == 0).unwrap_or(rest.len());
        std::str::from_utf8(&rest[..end])
            .map_err(|_| Error(format!("string at {at:#x} is not UTF-8")))
    }
    /// A fixed 16-byte name (segment or section), NUL-padded.
    fn name16(&self, at: usize) -> Result<String> {
        let raw = self.take::<16>(at)?;
        let end = raw.iter().position(|b| *b == 0).unwrap_or(16);
        Ok(String::from_utf8_lossy(&raw[..end]).into_owned())
    }
}

#[derive(Clone, Debug)]
pub struct Section {
    pub name: String,
    pub addr: u64,
    pub size: u64,
    pub offset: u32,
    pub flags: u32,
}

#[derive(Clone, Debug)]
pub struct Segment {
    pub name: String,
    pub vmaddr: u64,
    pub vmsize: u64,
    pub fileoff: u64,
    pub filesize: u64,
    /// Protection bits: 1 read, 2 write, 4 execute.
    pub initprot: u32,
    pub sections: Vec<Section>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DylibKind {
    Load,
    Weak,
    Reexport,
    Lazy,
    Upward,
}

#[derive(Clone, Debug)]
pub struct Dylib {
    pub path: String,
    pub kind: DylibKind,
}

impl Dylib {
    /// The short name dyld tools print: `libSystem`, `CoreFoundation`.
    pub fn short(&self) -> &str {
        let leaf = self.path.rsplit('/').next().unwrap_or(&self.path);
        let leaf = leaf.split('.').next().unwrap_or(leaf);
        leaf
    }
}

/// A `linkedit_data_command`: a blob in `__LINKEDIT`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Blob {
    pub offset: u32,
    pub size: u32,
}

/// A `dyld_info_command`: the old-style opcode streams and export trie.
#[derive(Clone, Copy, Debug, Default)]
pub struct DyldInfo {
    pub rebase: Blob,
    pub bind: Blob,
    pub weak_bind: Blob,
    pub lazy_bind: Blob,
    pub export: Blob,
}

#[derive(Debug)]
pub struct Image<'a> {
    pub data: &'a [u8],
    pub filetype: u32,
    pub flags: u32,
    pub segments: Vec<Segment>,
    /// In load order: import ordinal k (1-based) is `dylibs[k - 1]`.
    pub dylibs: Vec<Dylib>,
    /// The library's own install name (dylibs only).
    pub id: Option<String>,
    /// The entry point's offset from the start of `__TEXT` (executables).
    pub entry: Option<u64>,
    pub stack_size: u64,
    pub chained_fixups: Option<Blob>,
    pub exports_trie: Option<Blob>,
    /// Old-style rebase/bind opcodes and export trie (`LC_DYLD_INFO`).
    pub dyld_info: Option<DyldInfo>,
}

/// The arm64 image of a file: the file itself, or its arm64 slice when it
/// is a universal ("fat") file holding several architectures.
pub fn arm64_slice(data: &[u8]) -> Result<&[u8]> {
    const FAT_MAGIC: u32 = 0xcafe_babe;
    const FAT_MAGIC_64: u32 = 0xcafe_babf;
    let be32 = |at: usize| -> Result<u32> {
        data.get(at..at + 4)
            .map(|b| u32::from_be_bytes(b.try_into().unwrap()))
            .ok_or_else(|| Error("fat header is past the end".into()))
    };
    let be64 = |at: usize| -> Result<u64> {
        data.get(at..at + 8)
            .map(|b| u64::from_be_bytes(b.try_into().unwrap()))
            .ok_or_else(|| Error("fat header is past the end".into()))
    };
    let magic = be32(0)?;
    if magic != FAT_MAGIC && magic != FAT_MAGIC_64 {
        return Ok(data);
    }
    let wide = magic == FAT_MAGIC_64;
    let entry = if wide { 32 } else { 20 };
    for k in 0..be32(4)? as usize {
        let at = 8 + k * entry;
        if be32(at)? != CPU_TYPE_ARM64 {
            continue;
        }
        let (off, size) = if wide {
            (be64(at + 8)?, be64(at + 16)?)
        } else {
            (be32(at + 8)? as u64, be32(at + 12)? as u64)
        };
        return data
            .get(off as usize..(off + size) as usize)
            .ok_or_else(|| Error("the arm64 slice is past the end".into()));
    }
    bad("this universal file has no arm64 slice")
}

impl<'a> Image<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        let b = Bytes(data);
        if b.u32(0)? != MH_MAGIC_64 {
            return bad("not a 64-bit little-endian Mach-O (fat files are not split here)");
        }
        if b.u32(4)? != CPU_TYPE_ARM64 {
            return bad(format!("cpu type {:#x} is not arm64", b.u32(4)?));
        }
        let filetype = b.u32(12)?;
        let ncmds = b.u32(16)? as usize;
        let flags = b.u32(24)?;
        let mut img = Image {
            data,
            filetype,
            flags,
            segments: Vec::new(),
            dylibs: Vec::new(),
            id: None,
            entry: None,
            stack_size: 0,
            chained_fixups: None,
            exports_trie: None,
            dyld_info: None,
        };
        let mut at = 32;
        for _ in 0..ncmds {
            let cmd = b.u32(at)?;
            let size = b.u32(at + 4)? as usize;
            if size < 8 {
                return bad(format!("load command at {at:#x} has size {size}"));
            }
            match cmd {
                LC_SEGMENT_64 => {
                    let nsects = b.u32(at + 64)? as usize;
                    let mut seg = Segment {
                        name: b.name16(at + 8)?,
                        vmaddr: b.u64(at + 24)?,
                        vmsize: b.u64(at + 32)?,
                        fileoff: b.u64(at + 40)?,
                        filesize: b.u64(at + 48)?,
                        initprot: b.u32(at + 60)?,
                        sections: Vec::with_capacity(nsects),
                    };
                    for k in 0..nsects {
                        let s = at + 72 + k * 80;
                        seg.sections.push(Section {
                            name: b.name16(s)?,
                            addr: b.u64(s + 32)?,
                            size: b.u64(s + 40)?,
                            offset: b.u32(s + 48)?,
                            flags: b.u32(s + 64)?,
                        });
                    }
                    img.segments.push(seg);
                }
                LC_LOAD_DYLIB | LC_LOAD_WEAK_DYLIB | LC_REEXPORT_DYLIB | LC_LAZY_LOAD_DYLIB
                | LC_LOAD_UPWARD_DYLIB => {
                    let kind = match cmd {
                        LC_LOAD_WEAK_DYLIB => DylibKind::Weak,
                        LC_REEXPORT_DYLIB => DylibKind::Reexport,
                        LC_LAZY_LOAD_DYLIB => DylibKind::Lazy,
                        LC_LOAD_UPWARD_DYLIB => DylibKind::Upward,
                        _ => DylibKind::Load,
                    };
                    let name = b.u32(at + 8)? as usize;
                    img.dylibs.push(Dylib {
                        path: b.cstr(at + name)?.to_owned(),
                        kind,
                    });
                }
                LC_ID_DYLIB => {
                    let name = b.u32(at + 8)? as usize;
                    img.id = Some(b.cstr(at + name)?.to_owned());
                }
                LC_MAIN => {
                    img.entry = Some(b.u64(at + 8)?);
                    img.stack_size = b.u64(at + 16)?;
                }
                LC_DYLD_CHAINED_FIXUPS | LC_DYLD_EXPORTS_TRIE => {
                    let blob = Blob {
                        offset: b.u32(at + 8)?,
                        size: b.u32(at + 12)?,
                    };
                    if cmd == LC_DYLD_CHAINED_FIXUPS {
                        img.chained_fixups = Some(blob);
                    } else {
                        img.exports_trie = Some(blob);
                    }
                }
                LC_DYLD_INFO | LC_DYLD_INFO_ONLY => {
                    let blob = |k: usize| -> Result<Blob> {
                        Ok(Blob {
                            offset: b.u32(at + 8 + 8 * k)?,
                            size: b.u32(at + 12 + 8 * k)?,
                        })
                    };
                    img.dyld_info = Some(DyldInfo {
                        rebase: blob(0)?,
                        bind: blob(1)?,
                        weak_bind: blob(2)?,
                        lazy_bind: blob(3)?,
                        export: blob(4)?,
                    });
                }
                _ => {}
            }
            at += size;
        }
        Ok(img)
    }

    pub fn segment(&self, name: &str) -> Option<&Segment> {
        self.segments.iter().find(|s| s.name == name)
    }

    /// The lowest address any segment asks for (`__PAGEZERO` left out):
    /// the image's preferred base.
    pub fn base(&self) -> u64 {
        self.segments
            .iter()
            .filter(|s| s.initprot != 0 || s.filesize != 0)
            .map(|s| s.vmaddr)
            .min()
            .unwrap_or(0)
    }

    /// How many bytes of address space the image spans from its base.
    pub fn span(&self) -> u64 {
        let base = self.base();
        self.segments
            .iter()
            .filter(|s| s.vmaddr >= base)
            .map(|s| s.vmaddr + s.vmsize - base)
            .max()
            .unwrap_or(0)
    }

    pub(crate) fn blob(&self, b: Blob) -> Result<&'a [u8]> {
        let (o, n) = (b.offset as usize, b.size as usize);
        self.data
            .get(o..o + n)
            .ok_or_else(|| Error(format!("linkedit blob {o:#x}+{n:#x} is past the end")))
    }
}
