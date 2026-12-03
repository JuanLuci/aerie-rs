//! CoreFoundation (and the bits of CoreText and AppKit Noesis names), over
//! the same objects as the Objective-C layer: on Apple's systems the two
//! are one ("toll-free bridged"), and callers mix them.
//!
//! Constant strings (`CFSTR("...")`) live in the images themselves as
//! `{isa, flags, bytes, length}`, with `isa` pointing at
//! `___CFConstantStringClassReference`; they are read in place.
//!
//! Nothing is freed: CFRelease does nothing. The client makes few of these.

use std::ffi::{CStr, c_char, c_void};
use std::sync::{Mutex, OnceLock};

use super::objc::{Kind, class, get, object, string};

// Type ids: any distinct numbers do, callers only compare them.
const STRING_ID: u64 = 7;
const DICTIONARY_ID: u64 = 18;
const ARRAY_ID: u64 = 19;
const DATA_ID: u64 = 20;
const BOOLEAN_ID: u64 = 21;
const NUMBER_ID: u64 = 22;
const URL_ID: u64 = 29;
const OTHER_ID: u64 = 1;

/// The block constant strings point at as their class.
fn const_string_class() -> u64 {
    static C: OnceLock<u64> = OnceLock::new();
    *C.get_or_init(|| super::data(&[0; 16]))
}

/// A constant string's bytes and length, if `o` is one.
pub fn const_str(o: u64) -> Option<(*const u8, usize)> {
    if o == 0 || o % 8 != 0 {
        return None;
    }
    let w = o as *const u64;
    // Only pointers into mapped images are read: the class word must be ours.
    if unsafe { w.read() } != const_string_class() {
        return None;
    }
    unsafe { Some((w.add(2).read() as *const u8, w.add(3).read() as usize)) }
}

/// The text of a string object of either kind.
pub fn text(o: u64) -> Option<String> {
    if let Some((p, n)) = const_str(o) {
        let b = unsafe { std::slice::from_raw_parts(p, n) };
        return Some(String::from_utf8_lossy(b).into_owned());
    }
    match get(o).map(|x| &x.kind) {
        Some(Kind::Str(s)) => Some(s.to_string_lossy().into_owned()),
        _ => None,
    }
}

fn equal(a: u64, b: u64) -> bool {
    if a == b {
        return true;
    }
    if let (Some(x), Some(y)) = (text(a), text(b)) {
        return x == y;
    }
    match (get(a).map(|o| &o.kind), get(b).map(|o| &o.kind)) {
        (Some(Kind::Num(x)), Some(Kind::Num(y))) => x == y,
        (Some(Kind::Bool(x)), Some(Kind::Bool(y))) => x == y,
        (Some(Kind::Data(x)), Some(Kind::Data(y))) => x == y,
        _ => false,
    }
}

pub fn dict_get(d: u64, key: u64) -> u64 {
    match get(d).map(|o| &o.kind) {
        Some(Kind::Dict(v)) => v
            .lock()
            .unwrap()
            .iter()
            .find(|(k, _)| equal(*k, key))
            .map_or(0, |(_, v)| *v),
        _ => 0,
    }
}

// ---- generic --------------------------------------------------------------

extern "C" fn cf_retain(o: u64) -> u64 {
    o
}

extern "C" fn cf_release(_o: u64) {}

extern "C" fn cf_equal(a: u64, b: u64) -> bool {
    equal(a, b)
}

extern "C" fn cf_get_type_id(o: u64) -> u64 {
    if const_str(o).is_some() {
        return STRING_ID;
    }
    match get(o).map(|x| &x.kind) {
        Some(Kind::Str(_)) => STRING_ID,
        Some(Kind::Dict(_)) => DICTIONARY_ID,
        Some(Kind::Array(_)) => ARRAY_ID,
        Some(Kind::Data(_)) => DATA_ID,
        Some(Kind::Bool(_)) => BOOLEAN_ID,
        Some(Kind::Num(_) | Kind::Float(_)) => NUMBER_ID,
        Some(Kind::Url(_)) => URL_ID,
        Some(Kind::Sec(i)) => i.type_id(),
        _ => OTHER_ID,
    }
}

macro_rules! type_id {
    ($($f:ident = $v:expr;)*) => {
        $(extern "C" fn $f() -> u64 { $v })*
    };
}

type_id! {
    string_type_id = STRING_ID;
    dictionary_type_id = DICTIONARY_ID;
    array_type_id = ARRAY_ID;
    data_type_id = DATA_ID;
    boolean_type_id = BOOLEAN_ID;
    number_type_id = NUMBER_ID;
    url_type_id = URL_ID;
}

// ---- strings --------------------------------------------------------------

extern "C" fn string_create_with_c_string(_a: u64, s: *const c_char, _enc: u32) -> u64 {
    if s.is_null() {
        return 0;
    }
    string(&unsafe { CStr::from_ptr(s) }.to_string_lossy())
}

extern "C" fn string_create_with_bytes(
    _a: u64,
    b: *const u8,
    n: isize,
    _enc: u32,
    _ext: bool,
) -> u64 {
    let bytes = if b.is_null() || n <= 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(b, n as usize) }
    };
    string(&String::from_utf8_lossy(bytes))
}

extern "C" fn string_get_c_string_ptr(o: u64, _enc: u32) -> *const c_char {
    match get(o).map(|x| &x.kind) {
        Some(Kind::Str(s)) => s.as_ptr(),
        // Constant strings are not NUL-terminated for certain: no pointer,
        // which tells the caller to copy instead.
        _ => std::ptr::null(),
    }
}

extern "C" fn string_get_c_string(o: u64, buf: *mut c_char, cap: isize, _enc: u32) -> bool {
    let Some(t) = text(o) else { return false };
    if buf.is_null() || (t.len() as isize) >= cap {
        return false;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(t.as_ptr(), buf as *mut u8, t.len());
        *buf.add(t.len()) = 0;
    }
    true
}

extern "C" fn string_get_length(o: u64) -> isize {
    text(o).map_or(0, |t| t.encode_utf16().count() as isize)
}

extern "C" fn string_create_external_representation(_a: u64, o: u64, _enc: u32, _loss: u8) -> u64 {
    match text(o) {
        Some(t) => object(class("NSData"), Kind::Data(t.into_bytes())),
        None => 0,
    }
}

// ---- numbers and booleans -------------------------------------------------

// CFNumberType: SInt8 1, SInt16 2, SInt32 3, SInt64 4, Float32 5,
// Float64 6, Char 7, Short 8, Int 9, Long 10, LongLong 11, Float 12,
// Double 13, CFIndex 14, NSInteger 15, CGFloat 16.
fn number_size(ty: u32) -> (usize, bool) {
    match ty {
        1 | 7 => (1, false),
        2 | 8 => (2, false),
        3 | 9 => (4, false),
        5 | 12 => (4, true),
        6 | 13 | 16 => (8, true),
        _ => (8, false),
    }
}

extern "C" fn number_create(_a: u64, ty: u32, v: *const c_void) -> u64 {
    if v.is_null() {
        return 0;
    }
    let (size, float) = number_size(ty);
    let kind = unsafe {
        match (size, float) {
            (4, true) => Kind::Float((v as *const f32).read_unaligned() as f64),
            (8, true) => Kind::Float((v as *const f64).read_unaligned()),
            (1, _) => Kind::Num((v as *const i8).read() as i64),
            (2, _) => Kind::Num((v as *const i16).read_unaligned() as i64),
            (4, _) => Kind::Num((v as *const i32).read_unaligned() as i64),
            _ => Kind::Num((v as *const i64).read_unaligned()),
        }
    };
    object(class("NSNumber"), kind)
}

extern "C" fn number_get_value(o: u64, ty: u32, out: *mut c_void) -> bool {
    let (i, f) = match get(o).map(|x| &x.kind) {
        Some(Kind::Num(n)) => (*n, *n as f64),
        Some(Kind::Float(x)) => (*x as i64, *x),
        Some(Kind::Bool(b)) => (*b as i64, *b as i64 as f64),
        _ => return false,
    };
    if out.is_null() {
        return false;
    }
    let (size, float) = number_size(ty);
    unsafe {
        match (size, float) {
            (4, true) => (out as *mut f32).write_unaligned(f as f32),
            (8, true) => (out as *mut f64).write_unaligned(f),
            (1, _) => (out as *mut i8).write(i as i8),
            (2, _) => (out as *mut i16).write_unaligned(i as i16),
            (4, _) => (out as *mut i32).write_unaligned(i as i32),
            _ => (out as *mut i64).write_unaligned(i),
        }
    }
    true
}

// ---- dates: seconds since 2001-01-01 ---------------------------------------

extern "C" fn date_create(_a: u64, t: f64) -> u64 {
    object(class("NSDate"), Kind::Float(t))
}

extern "C" fn date_get_absolute_time(o: u64) -> f64 {
    match get(o).map(|x| &x.kind) {
        Some(Kind::Float(t)) => *t,
        _ => 0.0,
    }
}

extern "C" fn absolute_time_get_current() -> f64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    now - 978_307_200.0
}

pub(crate) fn boolean(v: bool) -> u64 {
    static T: OnceLock<u64> = OnceLock::new();
    static F: OnceLock<u64> = OnceLock::new();
    let slot = if v { &T } else { &F };
    *slot.get_or_init(|| object(class("NSNumber"), Kind::Bool(v)))
}

extern "C" fn boolean_get_value(o: u64) -> bool {
    matches!(get(o).map(|x| &x.kind), Some(Kind::Bool(true)))
}

// ---- data -----------------------------------------------------------------

pub(crate) extern "C" fn data_create(_a: u64, b: *const u8, n: isize) -> u64 {
    let v = if b.is_null() || n <= 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(b, n as usize) }.to_vec()
    };
    object(class("NSData"), Kind::Data(v))
}

extern "C" fn data_create_no_copy(a: u64, b: *const u8, n: isize, _dealloc: u64) -> u64 {
    data_create(a, b, n)
}

extern "C" fn data_get_length(o: u64) -> isize {
    match get(o).map(|x| &x.kind) {
        Some(Kind::Data(v)) => v.len() as isize,
        _ => 0,
    }
}

extern "C" fn data_get_byte_ptr(o: u64) -> *const u8 {
    match get(o).map(|x| &x.kind) {
        Some(Kind::Data(v)) => v.as_ptr(),
        _ => std::ptr::null(),
    }
}

// ---- arrays ---------------------------------------------------------------

fn array(items: Vec<u64>) -> u64 {
    object(class("NSArray"), Kind::Array(Mutex::new(items)))
}

pub(crate) extern "C" fn array_create(_a: u64, values: *const u64, n: isize, _cb: u64) -> u64 {
    let items = if values.is_null() || n <= 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(values, n as usize) }.to_vec()
    };
    array(items)
}

extern "C" fn array_create_mutable(_a: u64, _cap: isize, _cb: u64) -> u64 {
    array(Vec::new())
}

pub(crate) extern "C" fn array_get_count(o: u64) -> isize {
    match get(o).map(|x| &x.kind) {
        Some(Kind::Array(v)) => v.lock().unwrap().len() as isize,
        _ => 0,
    }
}

pub(crate) extern "C" fn array_get_value_at_index(o: u64, i: isize) -> u64 {
    match get(o).map(|x| &x.kind) {
        Some(Kind::Array(v)) => v.lock().unwrap().get(i as usize).copied().unwrap_or(0),
        _ => 0,
    }
}

extern "C" fn array_append_value(o: u64, v: u64) {
    if let Some(Kind::Array(a)) = get(o).map(|x| &x.kind) {
        a.lock().unwrap().push(v);
    }
}

// ---- dictionaries ---------------------------------------------------------

pub(crate) extern "C" fn dictionary_create_mutable(
    _a: u64,
    _cap: isize,
    _kcb: u64,
    _vcb: u64,
) -> u64 {
    object(
        class("NSMutableDictionary"),
        Kind::Dict(Mutex::new(Vec::new())),
    )
}

extern "C" fn dictionary_get_count(o: u64) -> isize {
    match get(o).map(|x| &x.kind) {
        Some(Kind::Dict(v)) => v.lock().unwrap().len() as isize,
        _ => 0,
    }
}

extern "C" fn dictionary_get_value(o: u64, k: u64) -> u64 {
    dict_get(o, k)
}

fn dict_put(o: u64, k: u64, v: u64, replace: bool) {
    if let Some(Kind::Dict(d)) = get(o).map(|x| &x.kind) {
        let mut d = d.lock().unwrap();
        match d.iter_mut().find(|(x, _)| equal(*x, k)) {
            Some(slot) if replace => slot.1 = v,
            Some(_) => {}
            None => d.push((k, v)),
        }
    }
}

extern "C" fn dictionary_add_value(o: u64, k: u64, v: u64) {
    dict_put(o, k, v, false);
}

pub(crate) extern "C" fn dictionary_set_value(o: u64, k: u64, v: u64) {
    dict_put(o, k, v, true);
}

extern "C" fn dictionary_apply_function(o: u64, f: extern "C" fn(u64, u64, u64), ctx: u64) {
    let pairs = match get(o).map(|x| &x.kind) {
        Some(Kind::Dict(d)) => d.lock().unwrap().clone(),
        _ => return,
    };
    for (k, v) in pairs {
        f(k, v, ctx);
    }
}

// ---- URLs and errors ------------------------------------------------------

extern "C" fn url_get_file_system_representation(
    o: u64,
    _resolve: bool,
    buf: *mut u8,
    cap: isize,
) -> bool {
    let p = match get(o).map(|x| &x.kind) {
        Some(Kind::Url(p)) => p.clone(),
        _ => match text(o) {
            Some(t) => t,
            None => return false,
        },
    };
    if buf.is_null() || p.len() as isize >= cap {
        return false;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(p.as_ptr(), buf, p.len());
        *buf.add(p.len()) = 0;
    }
    true
}

extern "C" fn error_copy_description(o: u64) -> u64 {
    string(&format!("error {o:#x}"))
}

extern "C" fn property_list_create(_a: u64, _d: u64, _opt: u64, _fmt: u64, _err: u64) -> u64 {
    0
}

// ---- CoreText: no system fonts yet -----------------------------------------

extern "C" fn font_collection_create(_descs: u64, _opts: u64) -> u64 {
    object(class("CTFontCollection"), Kind::Opaque)
}

extern "C" fn font_collection_matching(_c: u64) -> u64 {
    0
}

extern "C" fn font_descriptor_create(_attrs: u64) -> u64 {
    object(class("CTFontDescriptor"), Kind::Opaque)
}

extern "C" fn font_descriptor_copy_attribute(_d: u64, _a: u64) -> u64 {
    0
}

extern "C" fn ns_class_from_string(s: u64) -> u64 {
    text(s).map_or(0, |n| class(&n))
}

/// A variable holding `value` (a data import like `kCFBooleanTrue`, whose
/// address the image takes and reads the object from).
pub(crate) fn variable(value: u64) -> u64 {
    super::data(&[value])
}

fn constant(name: &str) -> Option<u64> {
    static VARS: OnceLock<Mutex<std::collections::HashMap<String, u64>>> = OnceLock::new();
    let make = || -> Option<u64> {
        Some(match name {
            "___CFConstantStringClassReference" => const_string_class(),
            "_kCFAllocatorDefault" | "_kCFAllocatorNull" | "_kCFAllocatorSystemDefault" => {
                variable(0)
            }
            "_kCFBooleanTrue" => variable(boolean(true)),
            "_kCFBooleanFalse" => variable(boolean(false)),
            "_kCFTypeArrayCallBacks"
            | "_kCFTypeDictionaryKeyCallBacks"
            | "_kCFTypeDictionaryValueCallBacks" => super::data(&[0; 8]),
            "_NSPasteboardTypeString" | "_NSStringPboardType" => {
                variable(string("public.utf8-plain-text"))
            }
            "_kCTFontFamilyNameAttribute" => variable(string("NSFontFamilyAttribute")),
            "_kCTFontURLAttribute" => variable(string("NSCTFontFileURLAttribute")),
            _ => return None,
        })
    };
    let mut m = VARS
        .get_or_init(|| Mutex::new(Default::default()))
        .lock()
        .unwrap();
    if let Some(v) = m.get(name) {
        return Some(*v);
    }
    let v = make()?;
    m.insert(name.to_owned(), v);
    Some(v)
}

pub fn resolve(name: &str) -> Option<u64> {
    if let Some(v) = constant(name) {
        return Some(v);
    }
    match super::host_name(name) {
        "CFRetain" => crate::addr!(cf_retain),
        "CFRelease" => crate::addr!(cf_release),
        "CFEqual" => crate::addr!(cf_equal),
        "CFGetTypeID" => crate::addr!(cf_get_type_id),
        "CFStringGetTypeID" => crate::addr!(string_type_id),
        "CFDictionaryGetTypeID" => crate::addr!(dictionary_type_id),
        "CFArrayGetTypeID" => crate::addr!(array_type_id),
        "CFDataGetTypeID" => crate::addr!(data_type_id),
        "CFBooleanGetTypeID" => crate::addr!(boolean_type_id),
        "CFNumberGetTypeID" => crate::addr!(number_type_id),
        "CFURLGetTypeID" => crate::addr!(url_type_id),
        "CFStringCreateWithCString" | "CFStringCreateWithCStringNoCopy" => {
            crate::addr!(string_create_with_c_string)
        }
        "CFStringCreateWithBytes" => crate::addr!(string_create_with_bytes),
        "CFStringGetCStringPtr" => crate::addr!(string_get_c_string_ptr),
        "CFStringGetCString" => crate::addr!(string_get_c_string),
        "CFStringGetLength" => crate::addr!(string_get_length),
        "CFStringCreateExternalRepresentation" => {
            crate::addr!(string_create_external_representation)
        }
        "CFNumberCreate" => crate::addr!(number_create),
        "CFDateCreate" => crate::addr!(date_create),
        "CFDateGetAbsoluteTime" => crate::addr!(date_get_absolute_time),
        "CFAbsoluteTimeGetCurrent" => crate::addr!(absolute_time_get_current),
        "CFNumberGetValue" => crate::addr!(number_get_value),
        "CFBooleanGetValue" => crate::addr!(boolean_get_value),
        "CFDataCreate" => crate::addr!(data_create),
        "CFDataCreateWithBytesNoCopy" => crate::addr!(data_create_no_copy),
        "CFDataGetLength" => crate::addr!(data_get_length),
        "CFDataGetBytePtr" => crate::addr!(data_get_byte_ptr),
        "CFArrayCreate" => crate::addr!(array_create),
        "CFArrayCreateMutable" => crate::addr!(array_create_mutable),
        "CFArrayGetCount" => crate::addr!(array_get_count),
        "CFArrayGetValueAtIndex" => crate::addr!(array_get_value_at_index),
        "CFArrayAppendValue" => crate::addr!(array_append_value),
        "CFDictionaryCreateMutable" => crate::addr!(dictionary_create_mutable),
        "CFDictionaryGetCount" => crate::addr!(dictionary_get_count),
        "CFDictionaryGetValue" => crate::addr!(dictionary_get_value),
        "CFDictionaryAddValue" => crate::addr!(dictionary_add_value),
        "CFDictionarySetValue" => crate::addr!(dictionary_set_value),
        "CFDictionaryApplyFunction" => crate::addr!(dictionary_apply_function),
        "CFURLGetFileSystemRepresentation" => crate::addr!(url_get_file_system_representation),
        "CFErrorCopyDescription" => crate::addr!(error_copy_description),
        "CFPropertyListCreateWithData" | "CFPropertyListCreateFromXMLData" => {
            crate::addr!(property_list_create)
        }
        "CTFontCollectionCreateWithFontDescriptors"
        | "CTFontCollectionCreateFromAvailableFonts" => {
            crate::addr!(font_collection_create)
        }
        "CTFontCollectionCreateMatchingFontDescriptors" => crate::addr!(font_collection_matching),
        "CTFontDescriptorCreateWithAttributes" => crate::addr!(font_descriptor_create),
        "CTFontDescriptorCopyAttribute" => crate::addr!(font_descriptor_copy_attribute),
        "NSClassFromString" => crate::addr!(ns_class_from_string),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionaries_strings_and_numbers() {
        let d = dictionary_create_mutable(0, 0, 0, 0);
        let k = string_create_with_c_string(0, c"key".as_ptr(), 0x0800_0100);
        let v = 42i32;
        let n = number_create(0, 3, &v as *const i32 as *const c_void);
        dictionary_add_value(d, k, n);
        // A different object with the same text finds it.
        let k2 = string("key");
        assert_eq!(dictionary_get_value(d, k2), n);
        let mut out = 0i64;
        assert!(number_get_value(n, 4, &mut out as *mut i64 as *mut c_void));
        assert_eq!(out, 42);
        assert_eq!(cf_get_type_id(d), DICTIONARY_ID);
        assert_eq!(dictionary_get_count(d), 1);
        // A constant string as an image holds one.
        let bytes = b"key";
        let lit = [const_string_class(), 0x7c8, bytes.as_ptr() as u64, 3];
        let lit = lit.as_ptr() as u64;
        assert_eq!(text(lit).as_deref(), Some("key"));
        assert_eq!(dictionary_get_value(d, lit), n);
        assert_eq!(cf_get_type_id(lit), STRING_ID);
    }
}
