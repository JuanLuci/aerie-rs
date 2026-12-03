//! A small Objective-C runtime: the few Foundation classes the client and
//! its .NET runtime message (process info, file manager folders, locale,
//! strings, numbers, arrays, URLs).
//!
//! Objects are leaked boxes that start with an `isa` word, as real ones do.
//! Selectors are interned C strings. `objc_msgSend` is an assembly entry
//! that saves the argument registers and hands them to `dispatch`, which
//! matches (class, selector). A message nothing here answers is logged once
//! and answers nil, which callers already handle (messaging nil is
//! ordinary Objective-C).

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_char};
use std::sync::{Mutex, OnceLock};

#[derive(Debug)]
pub(crate) enum Kind {
    Class(String),
    Str(CString),
    Num(i64),
    Float(f64),
    Bool(bool),
    Array(Mutex<Vec<u64>>),
    Dict(Mutex<Vec<(u64, u64)>>),
    Data(Vec<u8>),
    Url(String),
    /// Anything else: the payload means nothing.
    Opaque,
    Locale,
    ProcessInfo,
    FileManager,
    /// Security.framework's objects.
    Sec(super::sec::Item),
}

#[repr(C)]
pub(crate) struct Obj {
    pub isa: u64,
    pub kind: Kind,
}

fn leak(isa: u64, kind: Kind) -> u64 {
    Box::into_raw(Box::new(Obj { isa, kind })) as u64
}

/// Every object made here, so a pointer from elsewhere is not read as one.
fn known() -> &'static Mutex<HashSet<u64>> {
    static K: OnceLock<Mutex<HashSet<u64>>> = OnceLock::new();
    K.get_or_init(|| Mutex::new(HashSet::new()))
}

pub(crate) fn object(isa: u64, kind: Kind) -> u64 {
    let o = leak(isa, kind);
    known().lock().unwrap().insert(o);
    o
}

pub(crate) fn get(o: u64) -> Option<&'static Obj> {
    if o == 0 || !known().lock().unwrap().contains(&o) {
        return None;
    }
    Some(unsafe { &*(o as *const Obj) })
}

/// The class object named `name` (made on first ask).
pub fn class(name: &str) -> u64 {
    static CLASSES: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    let mut m = CLASSES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap();
    *m.entry(name.to_owned())
        .or_insert_with(|| object(0, Kind::Class(name.to_owned())))
}

pub(crate) fn class_name(o: u64) -> String {
    match get(o) {
        Some(Obj {
            kind: Kind::Class(n),
            ..
        }) => n.clone(),
        Some(Obj { isa, .. }) => match get(*isa) {
            Some(Obj {
                kind: Kind::Class(n),
                ..
            }) => n.clone(),
            _ => "?".into(),
        },
        None => format!("<{o:#x}>"),
    }
}

pub(crate) fn string(s: &str) -> u64 {
    object(
        class("NSString"),
        Kind::Str(CString::new(s.replace('\0', "")).unwrap()),
    )
}

fn singleton(slot: &OnceLock<u64>, make: impl FnOnce() -> u64) -> u64 {
    *slot.get_or_init(make)
}

// ---- selectors ------------------------------------------------------------

fn selectors() -> &'static Mutex<HashMap<String, u64>> {
    static S: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

extern "C" fn sel_register_name(name: *const c_char) -> u64 {
    let n = unsafe { CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned();
    let mut m = selectors().lock().unwrap();
    *m.entry(n.clone())
        .or_insert_with(|| CString::new(n).unwrap().into_raw() as u64)
}

fn sel_name(sel: u64) -> String {
    if sel == 0 {
        return String::new();
    }
    unsafe { CStr::from_ptr(sel as *const c_char) }
        .to_string_lossy()
        .into_owned()
}

extern "C" fn objc_get_class(name: *const c_char) -> u64 {
    class(&unsafe { CStr::from_ptr(name) }.to_string_lossy())
}

extern "C" fn class_get_name(c: u64) -> *const c_char {
    let n = class_name(c);
    let mut m = selectors().lock().unwrap();
    // Interned with the selectors: one stable string per name.
    *m.entry(n.clone())
        .or_insert_with(|| CString::new(n).unwrap().into_raw() as u64) as *const c_char
}

extern "C" fn object_get_class(o: u64) -> u64 {
    get(o).map_or(0, |x| x.isa)
}

extern "C" fn same(o: u64) -> u64 {
    o
}

extern "C" fn nothing() {}

extern "C" fn objc_alloc(cls: u64) -> u64 {
    if cls == 0 {
        return 0;
    }
    object(cls, Kind::Opaque)
}

extern "C" fn pool_push() -> u64 {
    1
}

// ---- messages -------------------------------------------------------------

/// The registers `objc_msgSend` saved: x0..x7, d0..d7, x8.
#[repr(C)]
pub struct Regs {
    x: [u64; 8],
    d: [u64; 8],
    x8: u64,
    lr: u64,
}

/// Darwin folder numbers (`NSSearchPathDirectory`) → a folder under HOME.
fn folder(which: u64) -> Option<&'static str> {
    Some(match which {
        1 => "Applications",
        5 => "Library",
        7 => "",
        9 => "Documents",
        12 => "Desktop",
        13 => "Library/Caches",
        14 => "Library/Application Support",
        15 => "Downloads",
        17 => "Movies",
        18 => "Music",
        19 => "Pictures",
        _ => return None,
    })
}

fn home() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/".into())
}

fn logged_once(class: &str, sel: &str) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let key = format!("[{class} {sel}]");
    if SEEN
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap()
        .insert(key.clone())
    {
        eprintln!("aerie-loader: objc {key} is not answered; nil");
    }
}

#[unsafe(no_mangle)]
extern "C" fn aerie_objc_dispatch(r: &mut Regs) -> u64 {
    let (me, sel) = (r.x[0], sel_name(r.x[1]));
    if me == 0 {
        return 0;
    }
    let obj = get(me);
    // A constant string from an image (CFSTR / @"..."): read in place.
    if obj.is_none() {
        if let Some((p, n)) = super::cf::const_str(me) {
            return match sel.as_str() {
                "UTF8String" | "cString" => {
                    // A NUL-terminated copy (the image's bytes may lack one).
                    let copy = string(&super::cf::text(me).unwrap_or_default());
                    match get(copy).map(|o| &o.kind) {
                        Some(Kind::Str(s)) => s.as_ptr() as u64,
                        _ => 0,
                    }
                }
                "length" => String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(p, n) })
                    .encode_utf16()
                    .count() as u64,
                "retain" | "release" | "autorelease" | "copy" => me,
                _ => {
                    logged_once("NSConstantString", &sel);
                    0
                }
            };
        }
    }
    let cls = class_name(me);
    if std::env::var_os("AERIE_TRACE").is_some() {
        eprintln!("  objc [{cls} {sel}]");
    }
    // Memory management: objects here live forever.
    if matches!(
        sel.as_str(),
        "retain" | "release" | "autorelease" | "self" | "init" | "copy" | "dealloc"
    ) {
        return me;
    }
    static PROCESS: OnceLock<u64> = OnceLock::new();
    static FILES: OnceLock<u64> = OnceLock::new();
    static LOCALE: OnceLock<u64> = OnceLock::new();
    match (obj.map(|o| &o.kind), sel.as_str()) {
        (Some(Kind::Class(c)), "alloc" | "new") => object(class(c), Kind::Opaque),
        (Some(Kind::Class(_)), "processInfo") => singleton(&PROCESS, || {
            object(class("NSProcessInfo"), Kind::ProcessInfo)
        }),
        (Some(Kind::Class(_)), "defaultManager") => {
            singleton(&FILES, || object(class("NSFileManager"), Kind::FileManager))
        }
        (Some(Kind::Class(_)), "currentLocale" | "systemLocale" | "autoupdatingCurrentLocale") => {
            singleton(&LOCALE, || object(class("NSLocale"), Kind::Locale))
        }
        (Some(Kind::Class(_)), "numberWithLong:" | "numberWithInt:" | "numberWithLongLong:") => {
            object(class("NSNumber"), Kind::Num(r.x[2] as i64))
        }
        (Some(Kind::Class(_)), "numberWithBool:") => {
            object(class("NSNumber"), Kind::Num((r.x[2] & 0xff) as i64))
        }
        (Some(Kind::Class(_)), "stringWithUTF8String:") => {
            if r.x[2] == 0 {
                0
            } else {
                string(&unsafe { CStr::from_ptr(r.x[2] as *const c_char) }.to_string_lossy())
            }
        }
        (Some(Kind::Class(_)), "stringWithFormat:") => {
            // The format alone; arguments are not filled in.
            let f = get(r.x[2]).and_then(|o| match &o.kind {
                Kind::Str(s) => Some(s.to_string_lossy().into_owned()),
                _ => None,
            });
            string(&f.unwrap_or_default())
        }
        (Some(Kind::ProcessInfo), "operatingSystemVersion") => {
            // NSOperatingSystemVersion {major, minor, patch}, returned
            // through x8. macOS 15, matching the kernel version uname gives.
            if r.x8 != 0 {
                unsafe {
                    std::ptr::copy_nonoverlapping([15u64, 0, 0].as_ptr(), r.x8 as *mut u64, 3)
                };
            }
            r.x8
        }
        (Some(Kind::ProcessInfo), "environment") => {
            static ENV: OnceLock<u64> = OnceLock::new();
            *ENV.get_or_init(|| {
                let pairs = std::env::vars()
                    .map(|(k, v)| (string(&k), string(&v)))
                    .collect();
                object(class("NSDictionary"), Kind::Dict(Mutex::new(pairs)))
            })
        }
        (Some(Kind::ProcessInfo), "processorCount" | "activeProcessorCount") => {
            std::thread::available_parallelism().map_or(1, |n| n.get() as u64)
        }
        (Some(Kind::ProcessInfo), "physicalMemory") => unsafe {
            libc::sysconf(libc::_SC_PHYS_PAGES) as u64 * libc::sysconf(libc::_SC_PAGESIZE) as u64
        },
        (Some(Kind::ProcessInfo), "isLowPowerModeEnabled" | "thermalState") => 0,
        (Some(Kind::ProcessInfo), "processIdentifier") => std::process::id() as u64,
        (Some(Kind::ProcessInfo), "beginActivityWithOptions:reason:") => {
            object(class("NSObject"), Kind::Opaque)
        }
        (
            Some(Kind::ProcessInfo),
            "endActivity:" | "disableAutomaticTermination:" | "enableAutomaticTermination:",
        ) => 0,
        (Some(Kind::FileManager), "URLsForDirectory:inDomains:") => {
            let urls = folder(r.x[2])
                .map(|f| {
                    let p = if f.is_empty() {
                        home()
                    } else {
                        format!("{}/{f}", home())
                    };
                    vec![object(class("NSURL"), Kind::Url(p))]
                })
                .unwrap_or_default();
            object(class("NSArray"), Kind::Array(Mutex::new(urls)))
        }
        (Some(Kind::Array(v)), "lastObject") => v.lock().unwrap().last().copied().unwrap_or(0),
        (Some(Kind::Array(v)), "firstObject") => v.lock().unwrap().first().copied().unwrap_or(0),
        (Some(Kind::Array(v)), "count") => v.lock().unwrap().len() as u64,
        (Some(Kind::Array(v)), "objectAtIndex:") => {
            v.lock().unwrap().get(r.x[2] as usize).copied().unwrap_or(0)
        }
        (Some(Kind::Dict(v)), "count") => v.lock().unwrap().len() as u64,
        (Some(Kind::Dict(_)), "objectForKey:") => super::cf::dict_get(me, r.x[2]),
        (Some(Kind::Url(p)), "path") => string(p),
        (Some(Kind::Url(p)), "absoluteString") => string(&format!("file://{p}")),
        (Some(Kind::Locale), "localeIdentifier") => string("en_US"),
        (Some(Kind::Locale), "languageCode") => string("en"),
        (Some(Kind::Locale), "countryCode") => string("US"),
        (Some(Kind::Str(s)), "UTF8String" | "cString" | "fileSystemRepresentation") => {
            s.as_ptr() as u64
        }
        (Some(Kind::Str(s)), "length") => s.to_string_lossy().encode_utf16().count() as u64,
        (Some(Kind::Num(n)), "getValue:") => {
            if r.x[2] != 0 {
                unsafe { (r.x[2] as *mut i64).write_unaligned(*n) };
            }
            0
        }
        (
            Some(Kind::Num(n)),
            "longValue" | "longLongValue" | "integerValue" | "intValue" | "boolValue",
        ) => *n as u64,
        _ => {
            logged_once(&cls, &sel);
            // A float return reads d0: make it 0 too.
            r.d[0] = 0;
            0
        }
    }
}

std::arch::global_asm!(
    ".globl aerie_objc_msgSend",
    ".p2align 2",
    "aerie_objc_msgSend:",
    "sub sp, sp, #160",
    "stp x0, x1, [sp]",
    "stp x2, x3, [sp, #16]",
    "stp x4, x5, [sp, #32]",
    "stp x6, x7, [sp, #48]",
    "stp d0, d1, [sp, #64]",
    "stp d2, d3, [sp, #80]",
    "stp d4, d5, [sp, #96]",
    "stp d6, d7, [sp, #112]",
    "stp x8, x30, [sp, #128]",
    "stp x29, x30, [sp, #144]",
    "add x29, sp, #144",
    "mov x0, sp",
    "bl aerie_objc_dispatch",
    "ldr d0, [sp, #64]",
    "ldp x29, x30, [sp, #144]",
    "add sp, sp, #160",
    "ret",
);

unsafe extern "C" {
    fn aerie_objc_msgSend();
}

/// Class objects the image imports as data (`_OBJC_CLASS_$_Name`).
fn class_import(name: &str) -> Option<u64> {
    name.strip_prefix("_OBJC_CLASS_$_").map(class)
}

pub fn resolve(name: &str) -> Option<u64> {
    if let Some(c) = class_import(name) {
        return Some(c);
    }
    match super::host_name(name) {
        "objc_msgSend" => crate::addr!(aerie_objc_msgSend),
        "objc_getClass" | "objc_lookUpClass" | "objc_getRequiredClass" => {
            crate::addr!(objc_get_class)
        }
        "sel_registerName" | "sel_getUid" => crate::addr!(sel_register_name),
        "class_getName" => crate::addr!(class_get_name),
        "object_getClass" => crate::addr!(object_get_class),
        "objc_retain"
        | "objc_release"
        | "objc_autorelease"
        | "objc_retainAutorelease"
        | "objc_retainAutoreleasedReturnValue"
        | "objc_autoreleaseReturnValue" => crate::addr!(same),
        "objc_autoreleasePoolPush" => crate::addr!(pool_push),
        "objc_autoreleasePoolPop" => crate::addr!(nothing),
        "objc_alloc" | "objc_alloc_init" | "objc_opt_new" => crate::addr!(objc_alloc),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sel(s: &CStr) -> u64 {
        sel_register_name(s.as_ptr())
    }

    #[test]
    fn messages_reach_foundation() {
        unsafe {
            let send0: extern "C" fn(u64, u64) -> u64 =
                std::mem::transmute(aerie_objc_msgSend as *const ());
            let fm = send0(class("NSFileManager"), sel(c"defaultManager"));
            let send2: extern "C" fn(u64, u64, u64, u64) -> u64 =
                std::mem::transmute(aerie_objc_msgSend as *const ());
            let urls = send2(fm, sel(c"URLsForDirectory:inDomains:"), 14, 1);
            let url = send0(urls, sel(c"lastObject"));
            let path = send0(url, sel(c"path"));
            let c = send0(path, sel(c"UTF8String"));
            let got = CStr::from_ptr(c as *const c_char)
                .to_string_lossy()
                .into_owned();
            assert!(got.ends_with("/Library/Application Support"), "{got}");
            // Unknown messages and nil answer nil.
            assert_eq!(send0(fm, sel(c"someSelectorNobodyHas")), 0);
            assert_eq!(send0(0, sel(c"length")), 0);
            assert_eq!(sel(c"length"), sel(c"length"));
        }
    }
}
