//! CommonCrypto: digests, HMAC, PBKDF2 and random bytes.
//!
//! The caller owns the context memory and .NET copies it byte for byte to
//! read a running hash, so the whole state lives inside the caller's
//! buffer, in no more room than Apple's own context types take:
//! `CC_MD5_CTX` 92 bytes, `CC_SHA1_CTX` 96, `CC_SHA256_CTX` 104,
//! `CC_SHA512_CTX` 208, `CCHmacContext` 384.
//!
//! Layout of a digest context here: the byte count (8 bytes, or 16 for the
//! 128-byte-block digests), the chaining words, then one block of pending
//! input. How much of the block is pending follows from the count.

use std::ffi::{c_int, c_void};

use sha2::digest::generic_array::GenericArray;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Alg {
    Md5,
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
}

impl Alg {
    fn block(self) -> usize {
        match self {
            Alg::Sha384 | Alg::Sha512 => 128,
            _ => 64,
        }
    }
    fn out(self) -> usize {
        match self {
            Alg::Md5 => 16,
            Alg::Sha1 => 20,
            Alg::Sha224 => 28,
            Alg::Sha256 => 32,
            Alg::Sha384 => 48,
            Alg::Sha512 => 64,
        }
    }
    /// Bytes of chaining state.
    fn words(self) -> usize {
        match self {
            Alg::Md5 => 16,
            Alg::Sha1 => 20,
            Alg::Sha224 | Alg::Sha256 => 32,
            Alg::Sha384 | Alg::Sha512 => 64,
        }
    }
    fn count_len(self) -> usize {
        if self.block() == 128 { 16 } else { 8 }
    }
    /// Size of a whole context.
    pub fn ctx_len(self) -> usize {
        self.count_len() + self.words() + self.block()
    }
}

const SHA224_IV: [u32; 8] = [
    0xc105_9ed8,
    0x367c_d507,
    0x3070_dd17,
    0xf70e_5939,
    0xffc0_0b31,
    0x6858_1511,
    0x64f9_8fa7,
    0xbefa_4fa4,
];
const SHA256_IV: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];
const SHA384_IV: [u64; 8] = [
    0xcbbb_9d5d_c105_9ed8,
    0x629a_292a_367c_d507,
    0x9159_015a_3070_dd17,
    0x152f_ecd8_f70e_5939,
    0x6733_2667_ffc0_0b31,
    0x8eb4_4a87_6858_1511,
    0xdb0c_2e0d_64f9_8fa7,
    0x47b5_481d_befa_4fa4,
];
const SHA512_IV: [u64; 8] = [
    0x6a09_e667_f3bc_c908,
    0xbb67_ae85_84ca_a73b,
    0x3c6e_f372_fe94_f82b,
    0xa54f_f53a_5f1d_36f1,
    0x510e_527f_ade6_82d1,
    0x9b05_688c_2b3e_6c1f,
    0x1f83_d9ab_fb41_bd6b,
    0x5be0_cd19_137e_2179,
];

/// A digest context over caller memory.
pub struct Ctx<'a> {
    alg: Alg,
    b: &'a mut [u8],
}

impl<'a> Ctx<'a> {
    /// # Safety
    /// `p` must point at `alg.ctx_len()` writable bytes.
    pub unsafe fn at(alg: Alg, p: *mut u8) -> Ctx<'a> {
        Ctx {
            alg,
            b: unsafe { std::slice::from_raw_parts_mut(p, alg.ctx_len()) },
        }
    }

    fn count(&self) -> u128 {
        let n = self.alg.count_len();
        let mut v = [0u8; 16];
        v[..n].copy_from_slice(&self.b[..n]);
        u128::from_le_bytes(v)
    }
    fn set_count(&mut self, c: u128) {
        let n = self.alg.count_len();
        self.b[..n].copy_from_slice(&c.to_le_bytes()[..n]);
    }
    fn state(&mut self) -> &mut [u8] {
        let (c, w) = (self.alg.count_len(), self.alg.words());
        &mut self.b[c..c + w]
    }

    pub fn init(&mut self) {
        self.b.fill(0);
        let alg = self.alg;
        let s = self.state();
        match alg {
            Alg::Md5 => put32(s, &[0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476]),
            Alg::Sha1 => put32(
                s,
                &[
                    0x6745_2301,
                    0xefcd_ab89,
                    0x98ba_dcfe,
                    0x1032_5476,
                    0xc3d2_e1f0,
                ],
            ),
            Alg::Sha224 => put32(s, &SHA224_IV),
            Alg::Sha256 => put32(s, &SHA256_IV),
            Alg::Sha384 => put64(s, &SHA384_IV),
            Alg::Sha512 => put64(s, &SHA512_IV),
        }
    }

    fn compress(&mut self, block: &[u8]) {
        let alg = self.alg;
        let s = self.state();
        match alg {
            Alg::Md5 => {
                let mut h = get32(s, 4);
                md5_block(&mut h, block);
                put32(s, &h);
            }
            Alg::Sha1 => {
                let mut h = get32(s, 5);
                sha1_block(&mut h, block);
                put32(s, &h);
            }
            Alg::Sha224 | Alg::Sha256 => {
                let mut h: [u32; 8] = get32(s, 8).try_into().unwrap();
                sha2::compress256(&mut h, &[*GenericArray::from_slice(block)]);
                put32(s, &h);
            }
            Alg::Sha384 | Alg::Sha512 => {
                let mut h: [u64; 8] = get64(s).try_into().unwrap();
                sha2::compress512(&mut h, &[*GenericArray::from_slice(block)]);
                put64(s, &h);
            }
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        let bl = self.alg.block();
        let count = self.count();
        let mut have = (count % bl as u128) as usize;
        self.set_count(count + data.len() as u128);
        let off = self.alg.count_len() + self.alg.words();
        while !data.is_empty() {
            let take = (bl - have).min(data.len());
            self.b[off + have..off + have + take].copy_from_slice(&data[..take]);
            have += take;
            data = &data[take..];
            if have == bl {
                let block = self.b[off..off + bl].to_vec();
                self.compress(&block);
                have = 0;
            }
        }
    }

    pub fn finish(&mut self, out: &mut [u8]) {
        let bl = self.alg.block();
        let bits = self.count().wrapping_mul(8);
        let len_bytes = if bl == 128 { 16 } else { 8 };
        let have = (self.count() % bl as u128) as usize;
        let pad = if have < bl - len_bytes {
            bl - len_bytes - have
        } else {
            2 * bl - len_bytes - have
        };
        let mut tail = vec![0u8; pad + len_bytes];
        tail[0] = 0x80;
        if self.alg == Alg::Md5 {
            tail[pad..].copy_from_slice(&(bits as u64).to_le_bytes());
        } else if bl == 128 {
            tail[pad..].copy_from_slice(&bits.to_be_bytes());
        } else {
            tail[pad..].copy_from_slice(&(bits as u64).to_be_bytes());
        }
        let count = self.count();
        self.update(&tail);
        self.set_count(count);
        let alg = self.alg;
        let n = alg.out();
        let s = self.state();
        match alg {
            Alg::Md5 => out[..n].copy_from_slice(&s[..n]),
            Alg::Sha384 | Alg::Sha512 => {
                let w = get64(s);
                let be: Vec<u8> = w.iter().flat_map(|x| x.to_be_bytes()).collect();
                out[..n].copy_from_slice(&be[..n]);
            }
            _ => {
                let w = get32(s, alg.words() / 4);
                let be: Vec<u8> = w.iter().flat_map(|x| x.to_be_bytes()).collect();
                out[..n].copy_from_slice(&be[..n]);
            }
        }
    }
}

// Chaining words are kept little-endian in memory, which for MD5 is also
// its output order.
fn put32(s: &mut [u8], w: &[u32]) {
    for (i, x) in w.iter().enumerate() {
        s[i * 4..i * 4 + 4].copy_from_slice(&x.to_le_bytes());
    }
}
fn get32(s: &[u8], n: usize) -> Vec<u32> {
    (0..n)
        .map(|i| u32::from_le_bytes(s[i * 4..i * 4 + 4].try_into().unwrap()))
        .collect()
}
fn put64(s: &mut [u8], w: &[u64]) {
    for (i, x) in w.iter().enumerate() {
        s[i * 8..i * 8 + 8].copy_from_slice(&x.to_le_bytes());
    }
}
fn get64(s: &[u8]) -> Vec<u64> {
    (0..8)
        .map(|i| u64::from_le_bytes(s[i * 8..i * 8 + 8].try_into().unwrap()))
        .collect()
}

/// SHA-1 (FIPS 180-4, 6.1.2) on one 64-byte block.
fn sha1_block(h: &mut [u32], block: &[u8]) {
    let mut w = [0u32; 80];
    for (i, c) in block.chunks(4).enumerate() {
        w[i] = u32::from_be_bytes(c.try_into().unwrap());
    }
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
    let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
    for (i, wi) in w.iter().enumerate() {
        let (f, k) = match i {
            0..=19 => ((b & c) | (!b & d), 0x5a82_7999),
            20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
            40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
            _ => (b ^ c ^ d, 0xca62_c1d6),
        };
        let t = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(*wi);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = t;
    }
    for (x, v) in h.iter_mut().zip([a, b, c, d, e]) {
        *x = x.wrapping_add(v);
    }
}

/// MD5 (RFC 1321) on one 64-byte block.
fn md5_block(h: &mut [u32], block: &[u8]) {
    const S: [u32; 16] = [7, 12, 17, 22, 5, 9, 14, 20, 4, 11, 16, 23, 6, 10, 15, 21];
    let m: Vec<u32> = block
        .chunks(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    let (mut a, mut b, mut c, mut d) = (h[0], h[1], h[2], h[3]);
    for i in 0..64 {
        let (f, g) = match i / 16 {
            0 => ((b & c) | (!b & d), i),
            1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
            2 => (b ^ c ^ d, (3 * i + 5) % 16),
            _ => (c ^ (b | !d), (7 * i) % 16),
        };
        let k = ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32;
        let s = S[(i / 16) * 4 + i % 4];
        let t = d;
        d = c;
        c = b;
        b = b.wrapping_add(
            a.wrapping_add(f)
                .wrapping_add(k)
                .wrapping_add(m[g])
                .rotate_left(s),
        );
        a = t;
    }
    for (x, v) in h.iter_mut().zip([a, b, c, d]) {
        *x = x.wrapping_add(v);
    }
}

pub fn digest(alg: Alg, data: &[u8]) -> Vec<u8> {
    let mut buf = vec![0u8; alg.ctx_len()];
    let mut c = unsafe { Ctx::at(alg, buf.as_mut_ptr()) };
    c.init();
    c.update(data);
    let mut out = vec![0u8; alg.out()];
    c.finish(&mut out);
    out
}

// ---- HMAC -----------------------------------------------------------------
//
// Context: the algorithm (8 bytes), the inner digest context (up to 208),
// then the key xor opad (one block, up to 128): 344 of the 384 bytes.

const HMAC_INNER: usize = 8;
const HMAC_OPAD: usize = 8 + 208;

fn hmac_alg(a: u32) -> Option<Alg> {
    Some(match a {
        0 => Alg::Sha1,
        1 => Alg::Md5,
        2 => Alg::Sha256,
        3 => Alg::Sha384,
        4 => Alg::Sha512,
        5 => Alg::Sha224,
        _ => return None,
    })
}

unsafe fn hmac_init(ctx: *mut u8, alg: Alg, code: u32, key: &[u8]) {
    let bl = alg.block();
    let mut k = if key.len() > bl {
        digest(alg, key)
    } else {
        key.to_vec()
    };
    k.resize(bl, 0);
    unsafe {
        (ctx as *mut u64).write_unaligned(code as u64);
        let mut inner = Ctx::at(alg, ctx.add(HMAC_INNER));
        inner.init();
        inner.update(&k.iter().map(|b| b ^ 0x36).collect::<Vec<_>>());
        let opad = std::slice::from_raw_parts_mut(ctx.add(HMAC_OPAD), bl);
        for (o, b) in opad.iter_mut().zip(&k) {
            *o = b ^ 0x5c;
        }
    }
}

unsafe fn hmac_finish(ctx: *mut u8, out: &mut [u8]) {
    let code = unsafe { (ctx as *const u64).read_unaligned() } as u32;
    let Some(alg) = hmac_alg(code) else { return };
    let mut inner_out = vec![0u8; alg.out()];
    unsafe { Ctx::at(alg, ctx.add(HMAC_INNER)) }.finish(&mut inner_out);
    let opad = unsafe { std::slice::from_raw_parts(ctx.add(HMAC_OPAD), alg.block()) };
    let mut outer = opad.to_vec();
    outer.extend_from_slice(&inner_out);
    out[..alg.out()].copy_from_slice(&digest(alg, &outer));
}

pub fn hmac(alg: Alg, key: &[u8], data: &[u8]) -> Vec<u8> {
    let code = match alg {
        Alg::Sha1 => 0,
        Alg::Md5 => 1,
        Alg::Sha256 => 2,
        Alg::Sha384 => 3,
        Alg::Sha512 => 4,
        Alg::Sha224 => 5,
    };
    let mut ctx = vec![0u8; 384];
    let mut out = vec![0u8; alg.out()];
    unsafe {
        hmac_init(ctx.as_mut_ptr(), alg, code, key);
        Ctx::at(alg, ctx.as_mut_ptr().add(HMAC_INNER)).update(data);
        hmac_finish(ctx.as_mut_ptr(), &mut out);
    }
    out
}

// ---- the C entry points ---------------------------------------------------

unsafe fn bytes<'a>(p: *const c_void, n: usize) -> &'a [u8] {
    if n == 0 || p.is_null() {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(p as *const u8, n) }
    }
}

macro_rules! digests {
    ($($alg:ident: $one:ident $init:ident $update:ident $final_:ident;)*) => {
        $(
            extern "C" fn $init(c: *mut u8) -> c_int {
                unsafe { Ctx::at(Alg::$alg, c) }.init();
                1
            }
            extern "C" fn $update(c: *mut u8, d: *const c_void, n: u32) -> c_int {
                unsafe { Ctx::at(Alg::$alg, c).update(bytes(d, n as usize)) };
                1
            }
            extern "C" fn $final_(md: *mut u8, c: *mut u8) -> c_int {
                let out = unsafe { std::slice::from_raw_parts_mut(md, Alg::$alg.out()) };
                unsafe { Ctx::at(Alg::$alg, c) }.finish(out);
                1
            }
            extern "C" fn $one(d: *const c_void, n: u32, md: *mut u8) -> *mut u8 {
                let v = digest(Alg::$alg, unsafe { bytes(d, n as usize) });
                unsafe { std::ptr::copy_nonoverlapping(v.as_ptr(), md, v.len()) };
                md
            }
        )*
        fn digest_entry(n: &str) -> Option<u64> {
            match n {
                $(
                    concat!("CC_", stringify!($alg)) => crate::addr!($one),
                    concat!("CC_", stringify!($alg), "_Init") => crate::addr!($init),
                    concat!("CC_", stringify!($alg), "_Update") => crate::addr!($update),
                    concat!("CC_", stringify!($alg), "_Final") => crate::addr!($final_),
                )*
                _ => None,
            }
        }
    };
}

// The entry points are named CC_MD5, CC_SHA1, ...; these let the macro
// spell the variant the same way.
impl Alg {
    #[allow(non_upper_case_globals)]
    const MD5: Alg = Alg::Md5;
    #[allow(non_upper_case_globals)]
    const SHA1: Alg = Alg::Sha1;
    #[allow(non_upper_case_globals)]
    const SHA224: Alg = Alg::Sha224;
    #[allow(non_upper_case_globals)]
    const SHA256: Alg = Alg::Sha256;
    #[allow(non_upper_case_globals)]
    const SHA384: Alg = Alg::Sha384;
    #[allow(non_upper_case_globals)]
    const SHA512: Alg = Alg::Sha512;
}

digests! {
    MD5: md5 md5_init md5_update md5_final;
    SHA1: sha1 sha1_init sha1_update sha1_final;
    SHA224: sha224 sha224_init sha224_update sha224_final;
    SHA256: sha256 sha256_init sha256_update sha256_final;
    SHA384: sha384 sha384_init sha384_update sha384_final;
    SHA512: sha512 sha512_init sha512_update sha512_final;
}

extern "C" fn cc_hmac_init(ctx: *mut u8, alg: u32, key: *const c_void, n: usize) {
    if let Some(a) = hmac_alg(alg) {
        unsafe { hmac_init(ctx, a, alg, bytes(key, n)) };
    }
}

extern "C" fn cc_hmac_update(ctx: *mut u8, d: *const c_void, n: usize) {
    let code = unsafe { (ctx as *const u64).read_unaligned() } as u32;
    if let Some(a) = hmac_alg(code) {
        unsafe { Ctx::at(a, ctx.add(HMAC_INNER)).update(bytes(d, n)) };
    }
}

extern "C" fn cc_hmac_final(ctx: *mut u8, out: *mut u8) {
    let code = unsafe { (ctx as *const u64).read_unaligned() } as u32;
    if let Some(a) = hmac_alg(code) {
        unsafe { hmac_finish(ctx, std::slice::from_raw_parts_mut(out, a.out())) };
    }
}

extern "C" fn cc_hmac(
    alg: u32,
    key: *const c_void,
    kn: usize,
    d: *const c_void,
    n: usize,
    out: *mut u8,
) {
    if let Some(a) = hmac_alg(alg) {
        let v = hmac(a, unsafe { bytes(key, kn) }, unsafe { bytes(d, n) });
        unsafe { std::ptr::copy_nonoverlapping(v.as_ptr(), out, v.len()) };
    }
}

const K_CC_SUCCESS: c_int = 0;
const K_CC_PARAM_ERROR: c_int = -4300;
const K_CC_UNIMPLEMENTED: c_int = -4305;

pub fn pbkdf2(alg: Alg, password: &[u8], salt: &[u8], rounds: u32, out: &mut [u8]) {
    let hl = alg.out();
    for (i, chunk) in out.chunks_mut(hl).enumerate() {
        let mut s = salt.to_vec();
        s.extend_from_slice(&(i as u32 + 1).to_be_bytes());
        let mut u = hmac(alg, password, &s);
        let mut t = u.clone();
        for _ in 1..rounds {
            u = hmac(alg, password, &u);
            for (a, b) in t.iter_mut().zip(&u) {
                *a ^= b;
            }
        }
        chunk.copy_from_slice(&t[..chunk.len()]);
    }
}

#[allow(clippy::too_many_arguments)]
extern "C" fn cc_pbkdf(
    algorithm: u32,
    password: *const c_void,
    pn: usize,
    salt: *const c_void,
    sn: usize,
    prf: u32,
    rounds: u32,
    out: *mut u8,
    on: usize,
) -> c_int {
    // kCCPBKDF2 = 2; PRFs kCCPRFHmacAlgSHA1 = 1 ... SHA512 = 5.
    let alg = match prf {
        1 => Alg::Sha1,
        2 => Alg::Sha224,
        3 => Alg::Sha256,
        4 => Alg::Sha384,
        5 => Alg::Sha512,
        _ => return K_CC_PARAM_ERROR,
    };
    if std::env::var_os("AERIE_CC").is_some() {
        eprintln!("aerie-loader: CCKeyDerivationPBKDF algo={algorithm} prf={prf} rounds={rounds} pn={pn} sn={sn} on={on}");
    }
    if algorithm != 2 || rounds == 0 {
        return K_CC_PARAM_ERROR;
    }
    let out = unsafe { std::slice::from_raw_parts_mut(out, on) };
    pbkdf2(
        alg,
        unsafe { bytes(password, pn) },
        unsafe { bytes(salt, sn) },
        rounds,
        out,
    );
    K_CC_SUCCESS
}

extern "C" fn cc_random(p: *mut c_void, n: usize) -> c_int {
    let mut done = 0;
    while done < n {
        let r = unsafe { libc::getrandom((p as *mut u8).add(done) as *mut c_void, n - done, 0) };
        if r <= 0 {
            return -1;
        }
        done += r as usize;
    }
    K_CC_SUCCESS
}

/// A cipher mode we do not provide says so.
extern "C" fn cc_unimplemented() -> c_int {
    if std::env::var_os("AERIE_TRACE").is_some() {
        eprintln!("aerie-loader: CCCryptor asked for an unimplemented mode");
    }
    K_CC_UNIMPLEMENTED
}

// ---- block ciphers (CCCryptor) -------------------------------------------
//
// .NET's managed symmetric pipeline (`UniversalCryptoTransform`) adds and
// strips PKCS#7 padding itself and drives the CommonCrypto cryptor with
// block-aligned, unpadded data. For the identity certificate it decrypts the
// exported key with AES-256-CBC and then re-encrypts it, as a PKCS#12, with
// 3DES-CBC. We implement AES (128/192/256) and DES/3DES, CBC and ECB, and
// PKCS#7 padding too, so the cryptor behaves like Apple's however it is
// driven.

const K_CC_BUFFER_TOO_SMALL: c_int = -4301;
const K_CC_ALIGNMENT_ERROR: c_int = -4303;
const K_CC_DECODE_ERROR: c_int = -4304;
const K_CC_KEY_SIZE_ERROR: c_int = -4309;

use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};

enum Cipher {
    Aes128(Box<aes::Aes128>),
    Aes192(Box<aes::Aes192>),
    Aes256(Box<aes::Aes256>),
    Des(Box<des::Des>),
    Tdes(Box<des::TdesEde3>),
}

impl Cipher {
    /// `alg` is CommonCrypto's `CCAlgorithm`: 0 = AES, 1 = DES, 2 = 3DES.
    fn new(alg: u32, key: &[u8]) -> Option<Cipher> {
        match (alg, key.len()) {
            (0, 16) => Some(Cipher::Aes128(Box::new(aes::Aes128::new(GenericArray::from_slice(key))))),
            (0, 24) => Some(Cipher::Aes192(Box::new(aes::Aes192::new(GenericArray::from_slice(key))))),
            (0, 32) => Some(Cipher::Aes256(Box::new(aes::Aes256::new(GenericArray::from_slice(key))))),
            (1, 8) => Some(Cipher::Des(Box::new(des::Des::new(GenericArray::from_slice(key))))),
            (2, 24) => Some(Cipher::Tdes(Box::new(des::TdesEde3::new(GenericArray::from_slice(key))))),
            _ => None,
        }
    }
    fn block_size(&self) -> usize {
        match self {
            Cipher::Aes128(_) | Cipher::Aes192(_) | Cipher::Aes256(_) => 16,
            Cipher::Des(_) | Cipher::Tdes(_) => 8,
        }
    }
    fn enc(&self, blk: &mut [u8]) {
        match self {
            Cipher::Aes128(c) => c.encrypt_block(GenericArray::from_mut_slice(blk)),
            Cipher::Aes192(c) => c.encrypt_block(GenericArray::from_mut_slice(blk)),
            Cipher::Aes256(c) => c.encrypt_block(GenericArray::from_mut_slice(blk)),
            Cipher::Des(c) => c.encrypt_block(GenericArray::from_mut_slice(blk)),
            Cipher::Tdes(c) => c.encrypt_block(GenericArray::from_mut_slice(blk)),
        }
    }
    fn dec(&self, blk: &mut [u8]) {
        match self {
            Cipher::Aes128(c) => c.decrypt_block(GenericArray::from_mut_slice(blk)),
            Cipher::Aes192(c) => c.decrypt_block(GenericArray::from_mut_slice(blk)),
            Cipher::Aes256(c) => c.decrypt_block(GenericArray::from_mut_slice(blk)),
            Cipher::Des(c) => c.decrypt_block(GenericArray::from_mut_slice(blk)),
            Cipher::Tdes(c) => c.decrypt_block(GenericArray::from_mut_slice(blk)),
        }
    }
}

struct Cryptor {
    decrypt: bool,
    cbc: bool,
    pkcs7: bool,
    cipher: Cipher,
    block: usize,
    iv: [u8; 16],
    buf: Vec<u8>,
}

impl Cryptor {
    /// Transform whole blocks from `input` into `output` (same length, a
    /// multiple of the block size), advancing the CBC chain.
    fn blocks(&mut self, input: &[u8], output: &mut [u8]) {
        let bs = self.block;
        for (chunk, out) in input.chunks_exact(bs).zip(output.chunks_exact_mut(bs)) {
            let mut blk = [0u8; 16];
            blk[..bs].copy_from_slice(chunk);
            if self.decrypt {
                let cph = blk;
                self.cipher.dec(&mut blk[..bs]);
                if self.cbc {
                    for j in 0..bs {
                        blk[j] ^= self.iv[j];
                    }
                    self.iv = cph;
                }
            } else {
                if self.cbc {
                    for j in 0..bs {
                        blk[j] ^= self.iv[j];
                    }
                }
                self.cipher.enc(&mut blk[..bs]);
                if self.cbc {
                    self.iv = blk;
                }
            }
            out.copy_from_slice(&blk[..bs]);
        }
    }
}

#[allow(clippy::too_many_arguments)]
extern "C" fn cc_cryptor_create(
    op: u32,
    mode: u32,
    alg: u32,
    padding: u32,
    iv: *const c_void,
    key: *const c_void,
    key_len: usize,
    _tweak: *const c_void,
    // The client is Apple-arm64 code, whose ABI packs stack arguments by their
    // natural size rather than rounding each to 8 bytes (as AAPCS, and so
    // Rust's `extern "C"` here, do). `tweakLength` (size_t) takes the first
    // stack slot; `numRounds` (int) and `options` (uint32) share the next 8
    // bytes; `cryptorRef` then sits at sp+16, not sp+24. Collapsing the two
    // 4-byte arguments into one slot we ignore puts `out` at that offset, so
    // the returned cryptor reaches the caller instead of a stale null.
    _tweak_len: usize,
    _rounds_and_options: u64,
    out: *mut *mut c_void,
) -> c_int {
    if std::env::var_os("AERIE_CC").is_some() {
        eprintln!("aerie-loader: CCCryptorCreate op={op} mode={mode} alg={alg} padding={padding} keylen={key_len}");
    }
    // kCCModeECB = 1, kCCModeCBC = 2.
    let cbc = match mode {
        1 => false,
        2 => true,
        _ => return cc_unimplemented(),
    };
    let cipher = match Cipher::new(alg, unsafe { bytes(key, key_len) }) {
        Some(c) => c,
        None if alg > 2 => return cc_unimplemented(),
        None => return K_CC_KEY_SIZE_ERROR,
    };
    let block = cipher.block_size();
    let mut iv_arr = [0u8; 16];
    if cbc && !iv.is_null() {
        iv_arr[..block].copy_from_slice(unsafe { bytes(iv, block) });
    }
    let c = Box::new(Cryptor {
        decrypt: op == 1,
        cbc,
        pkcs7: padding == 1,
        cipher,
        block,
        iv: iv_arr,
        buf: Vec::new(),
    });
    let p = Box::into_raw(c) as *mut c_void;
    unsafe { *out = p };
    if std::env::var_os("AERIE_CC").is_some() {
        eprintln!("aerie-loader: CCCryptorCreate -> ref {p:?} (out slot {out:?})");
    }
    K_CC_SUCCESS
}

/// The legacy 7-argument `CCCryptorCreate`. `options` bit 0 selects PKCS#7
/// padding and bit 1 selects ECB mode; the default (0) is CBC, no padding.
extern "C" fn cc_cryptor_create_legacy(
    op: u32,
    alg: u32,
    options: u32,
    key: *const c_void,
    key_len: usize,
    iv: *const c_void,
    out: *mut *mut c_void,
) -> c_int {
    if std::env::var_os("AERIE_CC").is_some() {
        eprintln!("aerie-loader: CCCryptorCreate (legacy) op={op} alg={alg} options={options} keylen={key_len}");
    }
    let mode = if options & 2 != 0 { 1 } else { 2 };
    let padding = u32::from(options & 1 != 0);
    cc_cryptor_create(
        op,
        mode,
        alg,
        padding,
        iv,
        key,
        key_len,
        std::ptr::null(),
        0,
        0,
        out,
    )
}

extern "C" fn cc_cryptor_update(
    r: *mut c_void,
    data_in: *const c_void,
    in_len: usize,
    data_out: *mut c_void,
    out_avail: usize,
    out_moved: *mut usize,
) -> c_int {
    if std::env::var_os("AERIE_CC").is_some() {
        eprintln!("aerie-loader: CCCryptorUpdate ref {r:?} in_len={in_len} out_avail={out_avail}");
    }
    if r.is_null() {
        return K_CC_PARAM_ERROR;
    }
    let c = unsafe { &mut *(r as *mut Cryptor) };
    c.buf.extend_from_slice(unsafe { bytes(data_in, in_len) });
    let bs = c.block;
    let nblocks = c.buf.len() / bs;
    // PKCS#7 decryption keeps one block back so Final can strip the padding.
    let reserve = usize::from(c.pkcs7 && c.decrypt && nblocks > 0);
    let emit = nblocks.saturating_sub(reserve) * bs;
    if emit > out_avail {
        return K_CC_BUFFER_TOO_SMALL;
    }
    let input: Vec<u8> = c.buf.drain(0..emit).collect();
    let mut produced = vec![0u8; emit];
    c.blocks(&input, &mut produced);
    unsafe {
        if emit > 0 {
            std::ptr::copy_nonoverlapping(produced.as_ptr(), data_out as *mut u8, emit);
        }
        if !out_moved.is_null() {
            *out_moved = emit;
        }
    }
    K_CC_SUCCESS
}

extern "C" fn cc_cryptor_final(
    r: *mut c_void,
    data_out: *mut c_void,
    out_avail: usize,
    out_moved: *mut usize,
) -> c_int {
    if std::env::var_os("AERIE_CC").is_some() {
        eprintln!("aerie-loader: CCCryptorFinal ref {r:?} out_avail={out_avail}");
    }
    if r.is_null() {
        return K_CC_PARAM_ERROR;
    }
    let c = unsafe { &mut *(r as *mut Cryptor) };
    let bs = c.block;
    let mut moved = 0usize;
    let mut status = K_CC_SUCCESS;
    if !c.pkcs7 {
        // No padding: a leftover partial block is a misaligned stream.
        if !c.buf.is_empty() {
            status = K_CC_ALIGNMENT_ERROR;
        }
    } else if c.decrypt {
        if c.buf.len() != bs {
            status = K_CC_ALIGNMENT_ERROR;
        } else {
            let input = std::mem::take(&mut c.buf);
            let mut plain = [0u8; 16];
            c.blocks(&input, &mut plain[..bs]);
            let pad = plain[bs - 1] as usize;
            if pad == 0 || pad > bs || plain[bs - pad..bs].iter().any(|&b| b as usize != pad) {
                status = K_CC_DECODE_ERROR;
            } else {
                let n = bs - pad;
                if n > out_avail {
                    status = K_CC_BUFFER_TOO_SMALL;
                } else {
                    unsafe {
                        if n > 0 {
                            std::ptr::copy_nonoverlapping(plain.as_ptr(), data_out as *mut u8, n);
                        }
                    }
                    moved = n;
                }
            }
        }
    } else {
        // Encryption: pad the trailing partial block (a full block when aligned).
        let pad = bs - (c.buf.len() % bs);
        let mut input = std::mem::take(&mut c.buf);
        input.extend(std::iter::repeat(pad as u8).take(pad));
        if input.len() > out_avail {
            status = K_CC_BUFFER_TOO_SMALL;
        } else {
            let mut produced = vec![0u8; input.len()];
            c.blocks(&input, &mut produced);
            unsafe {
                std::ptr::copy_nonoverlapping(produced.as_ptr(), data_out as *mut u8, produced.len());
            }
            moved = produced.len();
        }
    }
    unsafe {
        if !out_moved.is_null() {
            *out_moved = moved;
        }
    }
    status
}

extern "C" fn cc_cryptor_reset(r: *mut c_void, iv: *const c_void) -> c_int {
    if r.is_null() {
        return K_CC_PARAM_ERROR;
    }
    let c = unsafe { &mut *(r as *mut Cryptor) };
    c.buf.clear();
    let block = c.block;
    c.iv = [0u8; 16];
    if c.cbc && !iv.is_null() {
        c.iv[..block].copy_from_slice(unsafe { bytes(iv, block) });
    }
    K_CC_SUCCESS
}

extern "C" fn cc_cryptor_release(r: *mut c_void) -> c_int {
    if !r.is_null() {
        drop(unsafe { Box::from_raw(r as *mut Cryptor) });
    }
    K_CC_SUCCESS
}

extern "C" fn cc_cryptor_output_length(r: *mut c_void, in_len: usize, _final: bool) -> usize {
    // Upper bound: buffered bytes plus input, rounded up by one block for
    // padding. Callers size their output buffer from this.
    let (buffered, block) = if r.is_null() {
        (0, 16)
    } else {
        let c = unsafe { &*(r as *mut Cryptor) };
        (c.buf.len(), c.block)
    };
    ((buffered + in_len) / block + 1) * block
}

pub fn resolve(name: &str) -> Option<u64> {
    let n = super::host_name(name);
    digest_entry(n).or_else(|| match n {
        "CCHmacInit" => crate::addr!(cc_hmac_init),
        "CCHmacUpdate" => crate::addr!(cc_hmac_update),
        "CCHmacFinal" => crate::addr!(cc_hmac_final),
        "CCHmac" => crate::addr!(cc_hmac),
        "CCKeyDerivationPBKDF" => crate::addr!(cc_pbkdf),
        "CCRandomGenerateBytes" => crate::addr!(cc_random),
        "CCCryptorCreateWithMode" => crate::addr!(cc_cryptor_create),
        "CCCryptorCreate" => crate::addr!(cc_cryptor_create_legacy),
        "CCCryptorUpdate" => crate::addr!(cc_cryptor_update),
        "CCCryptorFinal" => crate::addr!(cc_cryptor_final),
        "CCCryptorReset" => crate::addr!(cc_cryptor_reset),
        "CCCryptorRelease" => crate::addr!(cc_cryptor_release),
        "CCCryptorGetOutputLength" => crate::addr!(cc_cryptor_output_length),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn digests_match_known_answers() {
        assert_eq!(
            hex(&digest(Alg::Md5, b"abc")),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        assert_eq!(
            hex(&digest(Alg::Sha1, b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex(&digest(Alg::Sha256, b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&digest(Alg::Sha384, b"abc")),
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
        );
        assert_eq!(
            hex(&digest(Alg::Sha224, b"abc")),
            "23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7"
        );
        // Two blocks, and input fed in odd pieces.
        let long = vec![b'a'; 1000];
        let mut buf = vec![0u8; Alg::Sha512.ctx_len()];
        let mut c = unsafe { Ctx::at(Alg::Sha512, buf.as_mut_ptr()) };
        c.init();
        for piece in long.chunks(37) {
            c.update(piece);
        }
        let mut out = [0u8; 64];
        c.finish(&mut out);
        assert_eq!(out.to_vec(), digest(Alg::Sha512, &long));
        assert_eq!(
            hex(&digest(Alg::Md5, b"")),
            "d41d8cd98f00b204e9800998ecf8427e"
        );
    }

    #[test]
    fn contexts_fit_apples_sizes() {
        assert!(Alg::Md5.ctx_len() <= 92);
        assert!(Alg::Sha1.ctx_len() <= 96);
        assert!(Alg::Sha256.ctx_len() <= 104);
        assert!(Alg::Sha512.ctx_len() <= 208);
        assert!(HMAC_OPAD + 128 <= 384);
    }

    #[test]
    fn aes_cbc_roundtrip_and_known_answer() {
        // NIST SP 800-38A F.2.5/F.2.6 AES-256-CBC vector (first block).
        let key = [
            0x60, 0x3d, 0xeb, 0x10, 0x15, 0xca, 0x71, 0xbe, 0x2b, 0x73, 0xae, 0xf0, 0x85, 0x7d,
            0x77, 0x81, 0x1f, 0x35, 0x2c, 0x07, 0x3b, 0x61, 0x08, 0xd7, 0x2d, 0x98, 0x10, 0xa3,
            0x09, 0x14, 0xdf, 0xf4,
        ];
        let iv = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x0f,
        ];
        let pt = [
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93,
            0x17, 0x2a,
        ];
        let ct = [
            0xf5, 0x8c, 0x4c, 0x04, 0xd6, 0xe5, 0xf1, 0xba, 0x77, 0x9e, 0xab, 0xfb, 0x5f, 0x7b,
            0xfb, 0xd6,
        ];
        let null: *const c_void = std::ptr::null();
        // Encrypt (no padding, one block).
        let mut cr: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            cc_cryptor_create(0, 2, 0, 0, iv.as_ptr().cast(), key.as_ptr().cast(), 32, null, 0, 0, &mut cr),
            K_CC_SUCCESS
        );
        let mut out = [0u8; 16];
        let mut moved = 0usize;
        assert_eq!(
            cc_cryptor_update(cr, pt.as_ptr().cast(), 16, out.as_mut_ptr().cast(), 16, &mut moved),
            K_CC_SUCCESS
        );
        assert_eq!(moved, 16);
        assert_eq!(out, ct);
        let mut fmoved = 0usize;
        assert_eq!(cc_cryptor_final(cr, std::ptr::null_mut(), 0, &mut fmoved), K_CC_SUCCESS);
        assert_eq!(fmoved, 0);
        cc_cryptor_release(cr);
        // Decrypt back.
        let mut cr2: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            cc_cryptor_create(1, 2, 0, 0, iv.as_ptr().cast(), key.as_ptr().cast(), 32, null, 0, 0, &mut cr2),
            K_CC_SUCCESS
        );
        let mut back = [0u8; 16];
        let mut m2 = 0usize;
        assert_eq!(
            cc_cryptor_update(cr2, ct.as_ptr().cast(), 16, back.as_mut_ptr().cast(), 16, &mut m2),
            K_CC_SUCCESS
        );
        assert_eq!(back, pt);
        cc_cryptor_release(cr2);
        // PKCS#7 round-trip across the streaming boundary.
        let msg = b"the quick brown fox!!"; // 21 bytes -> pads into 2 blocks
        let mut ce: *mut c_void = std::ptr::null_mut();
        cc_cryptor_create(0, 2, 0, 1, iv.as_ptr().cast(), key.as_ptr().cast(), 32, null, 0, 0, &mut ce);
        let mut enc = [0u8; 32];
        let mut em = 0usize;
        cc_cryptor_update(ce, msg.as_ptr().cast(), msg.len(), enc.as_mut_ptr().cast(), 32, &mut em);
        let mut ef = 0usize;
        cc_cryptor_final(ce, enc[em..].as_mut_ptr().cast(), 32 - em, &mut ef);
        assert_eq!(em + ef, 32);
        cc_cryptor_release(ce);
        let mut cd: *mut c_void = std::ptr::null_mut();
        cc_cryptor_create(1, 2, 0, 1, iv.as_ptr().cast(), key.as_ptr().cast(), 32, null, 0, 0, &mut cd);
        let mut dec = [0u8; 32];
        let mut dm = 0usize;
        cc_cryptor_update(cd, enc.as_ptr().cast(), 32, dec.as_mut_ptr().cast(), 32, &mut dm);
        let mut df = 0usize;
        cc_cryptor_final(cd, dec[dm..].as_mut_ptr().cast(), 32 - dm, &mut df);
        assert_eq!(&dec[..dm + df], msg);
        cc_cryptor_release(cd);
    }

    #[test]
    fn tdes_cbc_pkcs7_roundtrip() {
        // 3DES has an 8-byte block and a 24-byte key; exercise the block-size
        // plumbing and PKCS#7 padding that .NET's PKCS#12 path drives.
        let key: Vec<u8> = (0u8..24).collect();
        let iv: Vec<u8> = (0u8..8).collect();
        let null: *const c_void = std::ptr::null();
        let msg = b"identity key bytes that span several DES blocks!!"; // 49 bytes
        // alg=2 (3DES), mode=2 (CBC), padding=1 (PKCS#7).
        let mut ce: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            cc_cryptor_create(0, 2, 2, 1, iv.as_ptr().cast(), key.as_ptr().cast(), 24, null, 0, 0, &mut ce),
            K_CC_SUCCESS
        );
        let mut enc = vec![0u8; msg.len() + 8];
        let mut em = 0usize;
        cc_cryptor_update(ce, msg.as_ptr().cast(), msg.len(), enc.as_mut_ptr().cast(), enc.len(), &mut em);
        let mut ef = 0usize;
        cc_cryptor_final(ce, enc[em..].as_mut_ptr().cast(), enc.len() - em, &mut ef);
        let clen = em + ef;
        assert_eq!(clen % 8, 0);
        cc_cryptor_release(ce);
        let mut cd: *mut c_void = std::ptr::null_mut();
        cc_cryptor_create(1, 2, 2, 1, iv.as_ptr().cast(), key.as_ptr().cast(), 24, null, 0, 0, &mut cd);
        let mut dec = vec![0u8; clen];
        let mut dm = 0usize;
        cc_cryptor_update(cd, enc.as_ptr().cast(), clen, dec.as_mut_ptr().cast(), dec.len(), &mut dm);
        let mut df = 0usize;
        cc_cryptor_final(cd, dec[dm..].as_mut_ptr().cast(), dec.len() - dm, &mut df);
        assert_eq!(&dec[..dm + df], msg);
        cc_cryptor_release(cd);
    }

    #[test]
    fn hmac_and_pbkdf2_match_known_answers() {
        // RFC 4231 test case 2.
        assert_eq!(
            hex(&hmac(Alg::Sha256, b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // RFC 6070, 2 iterations.
        let mut out = [0u8; 20];
        pbkdf2(Alg::Sha1, b"password", b"salt", 2, &mut out);
        assert_eq!(hex(&out), "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957");
    }
}
