//! Security.framework: keys, certificates, trust evaluation and the little
//! of the keychain that .NET's crypto layer walks through.
//!
//! - Keys are elliptic-curve keys (P-256, P-384), made and used here.
//! - Certificates are their DER bytes; trust is checked with webpki against
//!   the system's root certificates (Android's or Linux's store, plus
//!   `$AERIE_CA_FILE`).
//! - The keychain keeps nothing on disk: .NET puts an ephemeral key in a
//!   temporary keychain only to find it again as an identity with its
//!   certificate, which is done here by matching public keys.
//!
//! TLS itself (SecureTransport) is in [`super::tls`].

use std::ffi::{c_char, c_int};
use std::sync::{Mutex, OnceLock};

use p256::ecdsa::signature::hazmat::PrehashSigner;
use rsa::pkcs1::{DecodeRsaPrivateKey, EncodeRsaPrivateKey, EncodeRsaPublicKey};
use rsa::traits::PublicKeyParts as _;
use rsa::{RsaPrivateKey, RsaPublicKey};
use rustls::pki_types::{CertificateDer, UnixTime};

/// Chatty per-call tracing for the key/cert crypto, off unless `AERIE_SEC` is
/// set. Errors are logged unconditionally; this is for the step-by-step.
macro_rules! secdbg {
    ($($a:tt)*) => {
        if std::env::var_os("AERIE_SEC").is_some() {
            eprintln!($($a)*);
        }
    };
}

use super::cf;
use super::objc::{Kind, class, get, object, string};

// OSStatus values.
pub(crate) const NO_ERR: c_int = 0;
const ERR_SEC_PARAM: c_int = -50;
const ERR_SEC_UNIMPLEMENTED: c_int = -4;
const ERR_SEC_ITEM_NOT_FOUND: c_int = -25300;
const ERR_SEC_NO_SUCH_KEYCHAIN: c_int = -25294;
const ERR_SEC_UNKNOWN_FORMAT: c_int = -25257;
const ERR_SEC_NO_TRUST_SETTINGS: c_int = -25263;

// Type ids (any distinct numbers; see cf.rs).
const CERT_ID: u64 = 60;
const KEY_ID: u64 = 61;
const IDENTITY_ID: u64 = 62;
const TRUST_ID: u64 = 63;
const POLICY_ID: u64 = 64;
const KEYCHAIN_ID: u64 = 65;
const SSL_ID: u64 = 66;

pub(crate) enum Item {
    Cert(Vec<u8>),
    Key(Key),
    Identity { cert: u64, key: u64 },
    Trust(Mutex<Trust>),
    Policy,
    Keychain,
    Ssl(Mutex<super::tls::Ssl>),
}

impl std::fmt::Debug for Item {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Sec({})", self.type_id())
    }
}

impl Item {
    pub(crate) fn type_id(&self) -> u64 {
        match self {
            Item::Cert(_) => CERT_ID,
            Item::Key(_) => KEY_ID,
            Item::Identity { .. } => IDENTITY_ID,
            Item::Trust(_) => TRUST_ID,
            Item::Policy => POLICY_ID,
            Item::Keychain => KEYCHAIN_ID,
            Item::Ssl(_) => SSL_ID,
        }
    }
}

pub(crate) fn make(item: Item) -> u64 {
    let name = match &item {
        Item::Cert(_) => "SecCertificate",
        Item::Key(_) => "SecKey",
        Item::Identity { .. } => "SecIdentity",
        Item::Trust(_) => "SecTrust",
        Item::Policy => "SecPolicy",
        Item::Keychain => "SecKeychain",
        Item::Ssl(_) => "SSLContext",
    };
    object(class(name), Kind::Sec(item))
}

pub(crate) fn item(o: u64) -> Option<&'static Item> {
    match get(o).map(|x| &x.kind) {
        Some(Kind::Sec(i)) => Some(i),
        _ => None,
    }
}

fn data_obj(b: &[u8]) -> u64 {
    cf::data_create(0, b.as_ptr(), b.len() as isize)
}

fn data_bytes(o: u64) -> Option<Vec<u8>> {
    match get(o).map(|x| &x.kind) {
        Some(Kind::Data(d)) => Some(d.clone()),
        _ => None,
    }
}

fn number(o: u64) -> Option<i64> {
    match get(o).map(|x| &x.kind) {
        Some(Kind::Num(n)) => Some(*n),
        Some(Kind::Float(f)) => Some(*f as i64),
        _ => None,
    }
}

/// The elements of a CFArray, or the object itself if it is not one.
fn elements(o: u64) -> Vec<u64> {
    match get(o).map(|x| &x.kind) {
        Some(Kind::Array(v)) => v.lock().unwrap().clone(),
        Some(_) => vec![o],
        None => Vec::new(),
    }
}

fn set_out(p: *mut u64, v: u64) {
    if !p.is_null() {
        unsafe { *p = v };
    }
}

// ---- constants ------------------------------------------------------------

/// `kSec...` names and the strings Apple gives them.
const CONSTANTS: &[(&str, &str)] = &[
    ("kSecAttrKeyType", "type"),
    ("kSecAttrKeySizeInBits", "bsiz"),
    ("kSecAttrKeyClass", "kcls"),
    ("kSecAttrKeyClassPublic", "0"),
    ("kSecAttrKeyClassPrivate", "1"),
    ("kSecAttrKeyTypeEC", "73"),
    ("kSecAttrKeyTypeECSECPrimeRandom", "73"),
    ("kSecAttrKeyTypeRSA", "42"),
    ("kSecAttrIsExtractable", "extr"),
    ("kSecAttrIsSensitive", "sens"),
    ("kSecClass", "class"),
    ("kSecClassCertificate", "cert"),
    ("kSecClassIdentity", "idnt"),
    ("kSecClassKey", "keys"),
    ("kSecMatchLimit", "m_Limit"),
    ("kSecMatchLimitAll", "m_LimitAll"),
    ("kSecMatchItemList", "m_ItemList"),
    ("kSecMatchSearchList", "m_SearchList"),
    ("kSecReturnRef", "r_Ref"),
    ("kSecUseDataProtectionKeychain", "nleg"),
    ("kSecInputIsAttributeName", "InputIs"),
    ("kSecInputIsDigest", "InputIsDigest"),
    ("kSecTransformInputAttributeName", "INPUT"),
    (
        "kSecKeyAlgorithmECDSASignatureDigestX962",
        "algid:sign:ECDSA:digest-X962",
    ),
    ("kSecKeyAlgorithmRSASignatureRaw", "algid:sign:RSA:raw"),
    (
        "kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA1",
        "algid:sign:RSA:digest-PKCS1v15:SHA1",
    ),
    (
        "kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA256",
        "algid:sign:RSA:digest-PKCS1v15:SHA256",
    ),
    (
        "kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA384",
        "algid:sign:RSA:digest-PKCS1v15:SHA384",
    ),
    (
        "kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA512",
        "algid:sign:RSA:digest-PKCS1v15:SHA512",
    ),
    (
        "kSecKeyAlgorithmRSASignatureDigestPSSSHA1",
        "algid:sign:RSA:digest-PSS:SHA1:SHA1:20",
    ),
    (
        "kSecKeyAlgorithmRSASignatureDigestPSSSHA256",
        "algid:sign:RSA:digest-PSS:SHA256:SHA256:32",
    ),
    (
        "kSecKeyAlgorithmRSASignatureDigestPSSSHA384",
        "algid:sign:RSA:digest-PSS:SHA384:SHA384:48",
    ),
    (
        "kSecKeyAlgorithmRSASignatureDigestPSSSHA512",
        "algid:sign:RSA:digest-PSS:SHA512:SHA512:64",
    ),
];

fn constant_text(name: &str) -> Option<&'static str> {
    CONSTANTS.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
}

/// The value of constant `name` (made once, so callers may compare pointers).
fn constant(name: &str) -> u64 {
    static VALUES: OnceLock<Mutex<std::collections::HashMap<String, u64>>> = OnceLock::new();
    let mut m = VALUES.get_or_init(Default::default).lock().unwrap();
    *m.entry(name.to_owned())
        .or_insert_with(|| string(constant_text(name).unwrap_or(name)))
}

fn is(o: u64, name: &str) -> bool {
    cf::text(o).as_deref() == constant_text(name)
}

fn lookup(dict: u64, name: &str) -> u64 {
    cf::dict_get(dict, constant(name))
}

// ---- DER ------------------------------------------------------------------

/// One DER element: its tag, its contents and what follows it.
fn tlv(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = b.split_first()?;
    let (&l0, mut rest) = rest.split_first()?;
    let len = if l0 < 0x80 {
        l0 as usize
    } else {
        let n = (l0 & 0x7f) as usize;
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        let v = rest[..n].iter().fold(0usize, |a, &x| (a << 8) | x as usize);
        rest = &rest[n..];
        v
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

/// The certificate's `(subject, subjectPublicKeyInfo)` contents.
fn cert_fields(der: &[u8]) -> Option<(&[u8], &[u8])> {
    let (_, cert, _) = tlv(der)?;
    let (_, tbs, _) = tlv(cert)?;
    let mut rest = tbs;
    let mut fields = Vec::new();
    while let Some((tag, c, r)) = tlv(rest) {
        if tag != 0xa0 {
            fields.push(c);
        }
        rest = r;
    }
    // serial, signature, issuer, validity, subject, spki
    Some((fields.get(4)?, fields.get(5)?))
}

const OID_EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_CN: &[u8] = &[0x55, 0x04, 0x03];

/// The public key in a subjectPublicKeyInfo's contents.
fn spki_key(spki: &[u8]) -> Option<Key> {
    let (_, alg, rest) = tlv(spki)?;
    let (_, bits, _) = tlv(rest)?;
    let point = bits.get(1..)?; // past the unused-bits byte
    let (_, oid, params) = tlv(alg)?;
    if oid == OID_EC {
        let (_, curve, _) = tlv(params)?;
        return Key::from_public(curve_of(curve)?, point);
    }
    if oid == OID_RSA {
        // RSAPublicKey: SEQUENCE { modulus, exponent }.
        let (_, seq, _) = tlv(point)?;
        let (_, modulus, _) = tlv(seq)?;
        let bits = modulus.iter().skip_while(|b| **b == 0).count() * 8;
        return Some(Key::RsaPublic(point.to_vec(), bits));
    }
    None
}

fn curve_of(oid: &[u8]) -> Option<Curve> {
    match oid {
        OID_P256 => Some(Curve::P256),
        OID_P384 => Some(Curve::P384),
        _ => None,
    }
}

/// The subject's common name.
fn common_name(subject: &[u8]) -> Option<String> {
    let mut rest = subject;
    while let Some((_, set, r)) = tlv(rest) {
        if let Some((_, atv, _)) = tlv(set) {
            if let Some((_, oid, value)) = tlv(atv) {
                if oid == OID_CN {
                    let (_, v, _) = tlv(value)?;
                    return Some(String::from_utf8_lossy(v).into_owned());
                }
            }
        }
        rest = r;
    }
    None
}

// ---- keys -----------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Curve {
    P256,
    P384,
}

pub(crate) enum Key {
    P256(Option<p256::ecdsa::SigningKey>, p256::ecdsa::VerifyingKey),
    P384(Option<p384::ecdsa::SigningKey>, p384::ecdsa::VerifyingKey),
    /// An RSA public key (PKCS#1 DER) and its size in bits: only described.
    RsaPublic(Vec<u8>, usize),
    /// A full RSA private key (the client generates one for its self-signed
    /// identity certificate, then signs the certificate's TBS with it).
    Rsa(RsaPrivateKey),
}

impl Key {
    fn generate(curve: Curve) -> Key {
        let mut rng = p256::elliptic_curve::rand_core::OsRng;
        match curve {
            Curve::P256 => {
                let sk = p256::ecdsa::SigningKey::random(&mut rng);
                let pk = *sk.verifying_key();
                Key::P256(Some(sk), pk)
            }
            Curve::P384 => {
                let sk = p384::ecdsa::SigningKey::random(&mut rng);
                let pk = *sk.verifying_key();
                Key::P384(Some(sk), pk)
            }
        }
    }

    fn from_public(curve: Curve, point: &[u8]) -> Option<Key> {
        Some(match curve {
            Curve::P256 => Key::P256(
                None,
                p256::ecdsa::VerifyingKey::from_sec1_bytes(point).ok()?,
            ),
            Curve::P384 => Key::P384(
                None,
                p384::ecdsa::VerifyingKey::from_sec1_bytes(point).ok()?,
            ),
        })
    }

    /// Apple's private form: the uncompressed point, then the scalar.
    fn from_private(curve: Curve, b: &[u8]) -> Option<Key> {
        let n = match curve {
            Curve::P256 => 32,
            Curve::P384 => 48,
        };
        if b.len() != 1 + 3 * n {
            return None;
        }
        let d = &b[1 + 2 * n..];
        Some(match curve {
            Curve::P256 => {
                let sk = p256::ecdsa::SigningKey::from_slice(d).ok()?;
                let pk = *sk.verifying_key();
                Key::P256(Some(sk), pk)
            }
            Curve::P384 => {
                let sk = p384::ecdsa::SigningKey::from_slice(d).ok()?;
                let pk = *sk.verifying_key();
                Key::P384(Some(sk), pk)
            }
        })
    }

    fn public(&self) -> Key {
        match self {
            Key::P256(_, p) => Key::P256(None, *p),
            Key::P384(_, p) => Key::P384(None, *p),
            Key::RsaPublic(d, n) => Key::RsaPublic(d.clone(), *n),
            Key::Rsa(sk) => {
                let der = rsa_public_der(sk);
                Key::RsaPublic(der, sk.n().bits())
            }
        }
    }

    fn is_private(&self) -> bool {
        matches!(self, Key::P256(Some(_), _) | Key::P384(Some(_), _) | Key::Rsa(_))
    }

    fn bits(&self) -> usize {
        match self {
            Key::P256(..) => 256,
            Key::P384(..) => 384,
            Key::RsaPublic(_, n) => *n,
            Key::Rsa(sk) => sk.n().bits(),
        }
    }

    /// The public point (EC) or PKCS#1 public key (RSA).
    pub(crate) fn public_bytes(&self) -> Vec<u8> {
        match self {
            Key::P256(_, p) => p.to_encoded_point(false).as_bytes().to_vec(),
            Key::P384(_, p) => p.to_encoded_point(false).as_bytes().to_vec(),
            Key::RsaPublic(d, _) => d.clone(),
            Key::Rsa(sk) => rsa_public_der(sk),
        }
    }

    fn external(&self) -> Vec<u8> {
        // Apple's external form: EC concatenates the public point and the
        // scalar; RSA is the PKCS#1 RSAPrivateKey (private) or RSAPublicKey DER.
        if let Key::Rsa(sk) = self {
            let d = sk
                .to_pkcs1_der()
                .map(|d| d.as_bytes().to_vec())
                .unwrap_or_default();
            secdbg!("aerie-loader: sec external(RSA private) {} bytes", d.len());
            return d;
        }
        let mut out = self.public_bytes();
        match self {
            Key::P256(Some(sk), _) => out.extend_from_slice(&sk.to_bytes()),
            Key::P384(Some(sk), _) => out.extend_from_slice(&sk.to_bytes()),
            _ => {}
        }
        out
    }

    /// An ECDSA signature (DER) over a digest.
    pub(crate) fn sign_digest(&self, digest: &[u8]) -> Option<Vec<u8>> {
        match self {
            Key::P256(Some(sk), _) => {
                let s: p256::ecdsa::Signature = sk.sign_prehash(digest).ok()?;
                Some(s.to_der().as_bytes().to_vec())
            }
            Key::P384(Some(sk), _) => {
                let s: p384::ecdsa::Signature = sk.sign_prehash(digest).ok()?;
                Some(s.to_der().as_bytes().to_vec())
            }
            _ => None,
        }
    }
}

/// PKCS#1 `RSAPublicKey` DER (SEQUENCE { modulus, publicExponent }), the form
/// Apple's `SecKeyCopyExternalRepresentation` returns for a public RSA key.
fn rsa_public_der(sk: &RsaPrivateKey) -> Vec<u8> {
    let d = RsaPublicKey::from(sk)
        .to_pkcs1_der()
        .map(|d| d.as_bytes().to_vec())
        .unwrap_or_default();
    secdbg!("aerie-loader: sec rsa_public_der {} bytes", d.len());
    d
}

/// Sign `digest` (already hashed) with RSA for the Apple signature algorithm
/// `alg`. Only the PKCS#1 v1.5 "digest" variants the client uses to self-sign
/// its certificate are handled; the hash is identified so the right DigestInfo
/// prefix is applied.
fn rsa_sign_digest(sk: &RsaPrivateKey, alg: u64, digest: &[u8]) -> Option<Vec<u8>> {
    use rsa::Pkcs1v15Sign;
    let pad = if is(alg, "kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA256") {
        Pkcs1v15Sign::new::<sha2::Sha256>()
    } else if is(alg, "kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA384") {
        Pkcs1v15Sign::new::<sha2::Sha384>()
    } else if is(alg, "kSecKeyAlgorithmRSASignatureDigestPKCS1v15SHA512") {
        Pkcs1v15Sign::new::<sha2::Sha512>()
    } else if is(alg, "kSecKeyAlgorithmRSASignatureRaw") {
        Pkcs1v15Sign::new_unprefixed()
    } else {
        return None;
    };
    sk.sign(pad, digest).ok()
}

pub(crate) fn key(o: u64) -> Option<&'static Key> {
    match item(o) {
        Some(Item::Key(k)) => Some(k),
        _ => None,
    }
}

/// The passphrase in a `SecItemImportExportKeyParameters` (version u32, flags
/// u32, then the `passphrase` `CFTypeRef` at offset 8). `SecItemExport` with
/// `kSecFormatWrappedPKCS8` encrypts the exported key under it.
/// The passphrase from a `SecItemImportExportKeyParameters` (its `passphrase`
/// `CFTypeRef` sits after the two leading `u32` fields). .NET picks the
/// passphrase for each export/import; the key export uses a fixed string, the
/// identity round-trip an empty one, and either must be used verbatim so the
/// wrapped key the caller re-imports decrypts under the same passphrase.
fn export_passphrase(params: u64) -> Vec<u8> {
    if params == 0 {
        return Vec::new();
    }
    let p = unsafe { (params as *const u64).add(1).read() };
    if p == 0 {
        return Vec::new();
    }
    if let Some(s) = cf::text(p) {
        s.into_bytes()
    } else {
        data_bytes(p).unwrap_or_default()
    }
}

/// The RSA private key as a PBES2-encrypted PKCS#8 (`EncryptedPrivateKeyInfo`),
/// the payload `SecItemExport(kSecFormatWrappedPKCS8)` returns. PBKDF2-HMAC-
/// SHA256 with AES-256-CBC — the scheme a managed PKCS#8 reader (.NET's) can
/// decrypt; its default (scrypt) would not be understood.
/// Recover an RSA private key from a PBES2-encrypted PKCS#8
/// (`EncryptedPrivateKeyInfo`), the form `SecItemImport(kSecFormatWrappedPKCS8)`
/// is handed. The passphrase is the one the matching export used.
fn decrypt_pkcs8(der: &[u8], password: &[u8]) -> Option<RsaPrivateKey> {
    use rsa::pkcs8::{DecodePrivateKey, EncryptedPrivateKeyInfo};
    let enc = EncryptedPrivateKeyInfo::try_from(der).ok()?;
    let doc = enc.decrypt(password).ok()?;
    RsaPrivateKey::from_pkcs8_der(doc.as_bytes()).ok()
}

/// An unencrypted RSA private key in either `RSAPrivateKey` (PKCS#1) or
/// `PrivateKeyInfo` (PKCS#8) DER.
fn rsa_private_from_der(der: &[u8]) -> Option<RsaPrivateKey> {
    use rsa::pkcs8::DecodePrivateKey;
    RsaPrivateKey::from_pkcs1_der(der)
        .ok()
        .or_else(|| RsaPrivateKey::from_pkcs8_der(der).ok())
}

fn rsa_pkcs8_encrypted(sk: &RsaPrivateKey, password: &[u8]) -> Option<Vec<u8>> {
    use p256::elliptic_curve::rand_core::{OsRng, RngCore};
    use rsa::pkcs8::pkcs5::pbes2;
    use rsa::pkcs8::{EncodePrivateKey, PrivateKeyInfo};
    let doc = sk.to_pkcs8_der().ok()?;
    let mut rng = OsRng;
    let mut salt = [0u8; 16];
    let mut iv = [0u8; 16];
    rng.fill_bytes(&mut salt);
    rng.fill_bytes(&mut iv);
    let params = pbes2::Parameters::pbkdf2_sha256_aes256cbc(2048, &salt, &iv).ok()?;
    let pki = PrivateKeyInfo::try_from(doc.as_bytes()).ok()?;
    let enc = pki.encrypt_with_params(params, password).ok()?;
    Some(enc.as_bytes().to_vec())
}

fn curve_for(bits: i64) -> Option<Curve> {
    match bits {
        256 => Some(Curve::P256),
        384 => Some(Curve::P384),
        _ => None,
    }
}

extern "C" fn sec_key_create_random_key(attrs: u64, err: *mut u64) -> u64 {
    set_out(err, 0);
    let ty = lookup(attrs, "kSecAttrKeyType");
    let bits = number(lookup(attrs, "kSecAttrKeySizeInBits")).unwrap_or(256);
    let ec = is(ty, "kSecAttrKeyTypeEC") || is(ty, "kSecAttrKeyTypeECSECPrimeRandom");
    if is(ty, "kSecAttrKeyTypeRSA") {
        let mut rng = p256::elliptic_curve::rand_core::OsRng;
        return match RsaPrivateKey::new(&mut rng, bits as usize) {
            Ok(sk) => {
                secdbg!("aerie-loader: sec RSA {bits}-bit key generated");
                make(Item::Key(Key::Rsa(sk)))
            }
            Err(e) => {
                eprintln!("aerie-loader: SecKeyCreateRandomKey: RSA {bits}-bit keygen failed: {e}");
                0
            }
        };
    }
    match (ec, curve_for(bits)) {
        (true, Some(c)) => make(Item::Key(Key::generate(c))),
        _ => {
            eprintln!(
                "aerie-loader: SecKeyCreateRandomKey: no {} key of {bits} bits here",
                cf::text(ty).unwrap_or_default()
            );
            0
        }
    }
}

extern "C" fn sec_key_copy_public_key(k: u64) -> u64 {
    key(k).map_or(0, |k| make(Item::Key(k.public())))
}

extern "C" fn sec_key_copy_external_representation(k: u64, err: *mut u64) -> u64 {
    set_out(err, 0);
    key(k).map_or(0, |k| {
        let d = k.external();
        if let Ok(p) = std::env::var("AERIE_SEC_DUMP") {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let _ = std::fs::write(format!("{p}.ext{n}"), &d);
        }
        secdbg!(
            "aerie-loader: sec SecKeyCopyExternalRepresentation {}-bit {} -> {} bytes",
            k.bits(),
            if k.is_private() { "private" } else { "public" },
            d.len()
        );
        data_obj(&d)
    })
}

extern "C" fn sec_key_create_with_data(data: u64, attrs: u64, err: *mut u64) -> u64 {
    set_out(err, 0);
    let Some(b) = data_bytes(data) else { return 0 };
    let ty = lookup(attrs, "kSecAttrKeyType");
    let private = is(lookup(attrs, "kSecAttrKeyClass"), "kSecAttrKeyClassPrivate");
    if is(ty, "kSecAttrKeyTypeRSA") {
        if private {
            // Apple's external private form is PKCS#1 RSAPrivateKey DER.
            return match RsaPrivateKey::from_pkcs1_der(&b) {
                Ok(sk) => make(Item::Key(Key::Rsa(sk))),
                Err(e) => {
                    eprintln!("aerie-loader: SecKeyCreateWithData: RSA private import failed: {e}");
                    0
                }
            };
        }
        let bits = tlv(&b)
            .and_then(|(_, seq, _)| tlv(seq))
            .map_or(0, |(_, m, _)| m.iter().skip_while(|x| **x == 0).count() * 8);
        return make(Item::Key(Key::RsaPublic(b, bits)));
    }
    // EC: the size follows from the length.
    let n = if private {
        (b.len() - 1) / 3
    } else {
        (b.len() - 1) / 2
    };
    let Some(curve) = curve_for(n as i64 * 8) else {
        return 0;
    };
    let k = if private {
        Key::from_private(curve, &b)
    } else {
        Key::from_public(curve, &b)
    };
    k.map_or(0, |k| make(Item::Key(k)))
}

extern "C" fn sec_key_copy_attributes(k: u64) -> u64 {
    let Some(k) = key(k) else { return 0 };
    let d = cf::dictionary_create_mutable(0, 0, 0, 0);
    let bits = k.bits() as i64;
    let ty = match k {
        Key::RsaPublic(..) | Key::Rsa(_) => "kSecAttrKeyTypeRSA",
        _ => "kSecAttrKeyTypeECSECPrimeRandom",
    };
    let class = if k.is_private() {
        "kSecAttrKeyClassPrivate"
    } else {
        "kSecAttrKeyClassPublic"
    };
    let n = object(class_of_number(), Kind::Num(bits));
    cf::dictionary_set_value(d, constant("kSecAttrKeySizeInBits"), n);
    cf::dictionary_set_value(d, constant("kSecAttrKeyType"), constant(ty));
    cf::dictionary_set_value(d, constant("kSecAttrKeyClass"), constant(class));
    d
}

fn class_of_number() -> u64 {
    class("NSNumber")
}

extern "C" fn sec_key_get_block_size(k: u64) -> usize {
    match key(k) {
        // RSA: the modulus; EC: what Apple reports, the signature size.
        Some(Key::RsaPublic(_, n)) => n / 8,
        Some(Key::Rsa(sk)) => sk.size(),
        Some(Key::P256(..)) => 72,
        Some(Key::P384(..)) => 104,
        None => 0,
    }
}

extern "C" fn sec_key_create_signature(k: u64, alg: u64, data: u64, err: *mut u64) -> u64 {
    set_out(err, 0);
    let (Some(k), Some(digest)) = (key(k), data_bytes(data)) else {
        return 0;
    };
    if let Key::Rsa(sk) = k {
        secdbg!(
            "aerie-loader: sec SecKeyCreateSignature RSA alg={} digest={} bytes",
            cf::text(alg).unwrap_or_default(),
            digest.len()
        );
        return match rsa_sign_digest(sk, alg, &digest) {
            Some(s) => {
                if let Ok(p) = std::env::var("AERIE_SEC_DUMP") {
                    let _ = std::fs::write(format!("{p}.sig"), &s);
                    let _ = std::fs::write(format!("{p}.digest"), &digest);
                    let _ = std::fs::write(format!("{p}.pub"), rsa_public_der(sk));
                }
                secdbg!("aerie-loader: sec RSA signature {} bytes", s.len());
                data_obj(&s)
            }
            None => {
                eprintln!(
                    "aerie-loader: SecKeyCreateSignature: RSA {} is not supported",
                    cf::text(alg).unwrap_or_default()
                );
                0
            }
        };
    }
    if !is(alg, "kSecKeyAlgorithmECDSASignatureDigestX962") {
        eprintln!(
            "aerie-loader: SecKeyCreateSignature: {} is not supported",
            cf::text(alg).unwrap_or_default()
        );
        return 0;
    }
    k.sign_digest(&digest).map_or(0, |s| data_obj(&s))
}

// ---- certificates and identities -----------------------------------------

pub(crate) fn cert_der(o: u64) -> Option<&'static [u8]> {
    match item(o) {
        Some(Item::Cert(d)) => Some(d),
        Some(Item::Identity { cert, .. }) => cert_der(*cert),
        _ => None,
    }
}

pub(crate) fn new_cert(der: Vec<u8>) -> u64 {
    make(Item::Cert(der))
}

extern "C" fn sec_certificate_create_with_data(_a: u64, data: u64) -> u64 {
    let Some(d) = data_bytes(data) else { return 0 };
    if let Ok(p) = std::env::var("AERIE_SEC_DUMP") {
        let _ = std::fs::write(format!("{p}.cert"), &d);
        eprintln!(
            "aerie-loader: sec SecCertificateCreateWithData {} bytes, cert_fields={}",
            d.len(),
            cert_fields(&d).is_some()
        );
    }
    if cert_fields(&d).is_some() {
        new_cert(d)
    } else {
        0
    }
}

extern "C" fn sec_certificate_copy_data(c: u64) -> u64 {
    cert_der(c).map_or(0, data_obj)
}

extern "C" fn sec_certificate_copy_subject_summary(c: u64) -> u64 {
    let cn = cert_der(c)
        .and_then(cert_fields)
        .and_then(|(s, _)| common_name(s));
    string(&cn.unwrap_or_default())
}

extern "C" fn sec_certificate_copy_key(c: u64) -> u64 {
    cert_der(c)
        .and_then(cert_fields)
        .and_then(|(_, spki)| spki_key(spki))
        .map_or(0, |k| make(Item::Key(k)))
}

/// The public key bytes in a certificate.
fn cert_public(der: &[u8]) -> Option<Vec<u8>> {
    cert_fields(der)
        .and_then(|(_, spki)| spki_key(spki))
        .map(|k| k.public_bytes())
}

extern "C" fn sec_identity_copy_certificate(id: u64, out: *mut u64) -> c_int {
    match item(id) {
        Some(Item::Identity { cert, .. }) => {
            set_out(out, *cert);
            NO_ERR
        }
        _ => ERR_SEC_PARAM,
    }
}

extern "C" fn sec_identity_copy_private_key(id: u64, out: *mut u64) -> c_int {
    match item(id) {
        Some(Item::Identity { key, .. }) => {
            set_out(out, *key);
            NO_ERR
        }
        _ => ERR_SEC_PARAM,
    }
}

macro_rules! type_ids {
    ($($f:ident = $v:expr;)*) => {
        $(extern "C" fn $f() -> u64 { $v })*
    };
}

type_ids! {
    cert_type_id = CERT_ID;
    key_type_id = KEY_ID;
    identity_type_id = IDENTITY_ID;
    trust_type_id = TRUST_ID;
}

extern "C" fn sec_copy_error_message_string(status: c_int, _r: u64) -> u64 {
    string(&format!("Security error {status}"))
}

// ---- the keychain ---------------------------------------------------------

/// Private keys put in a keychain, to be found again with their certificate.
fn stored_keys() -> &'static Mutex<Vec<u64>> {
    static K: OnceLock<Mutex<Vec<u64>>> = OnceLock::new();
    K.get_or_init(Default::default)
}

/// An exported key is a handle to the key object.
const EXPORT_MAGIC: &[u8; 8] = b"AERIEKEY";

extern "C" fn sec_keychain_create(
    _path: *const c_char,
    _n: u32,
    _pass: *const u8,
    _prompt: bool,
    _access: u64,
    out: *mut u64,
) -> c_int {
    set_out(out, make(Item::Keychain));
    NO_ERR
}

extern "C" fn sec_keychain_open(_path: *const c_char, out: *mut u64) -> c_int {
    set_out(out, make(Item::Keychain));
    NO_ERR
}

extern "C" fn sec_keychain_copy_default(out: *mut u64) -> c_int {
    static D: OnceLock<u64> = OnceLock::new();
    set_out(out, *D.get_or_init(|| make(Item::Keychain)));
    NO_ERR
}

extern "C" fn sec_ok() -> c_int {
    NO_ERR
}

extern "C" fn sec_keychain_item_copy_keychain(_item: u64, out: *mut u64) -> c_int {
    set_out(out, 0);
    ERR_SEC_NO_SUCH_KEYCHAIN
}

extern "C" fn sec_item_export(
    item: u64,
    _fmt: u32,
    _flags: u32,
    _params: u64,
    out: *mut u64,
) -> c_int {
    let Some(k) = key(item) else {
        return ERR_SEC_UNIMPLEMENTED;
    };
    // kSecFormatWrappedPKCS8 (5): the caller wants the private key as an
    // encrypted PKCS#8 it will decrypt itself (e.g. .NET building an
    // X509Certificate2 with its private key). Return the real bytes.
    if _fmt == 5 {
        if let Key::Rsa(sk) = k {
            let pass = export_passphrase(_params);
            if let Some(der) = rsa_pkcs8_encrypted(sk, &pass) {
                if let Ok(p) = std::env::var("AERIE_SEC_DUMP") {
                    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let _ = std::fs::write(format!("{p}.enc{n}"), &der);
                    let _ = std::fs::write(format!("{p}.pass{n}"), &pass);
                    eprintln!(
                        "aerie-loader: sec export#{n} wrapped-PKCS8 {} bytes, pass={:?}",
                        der.len(),
                        String::from_utf8_lossy(&pass)
                    );
                }
                set_out(out, data_obj(&der));
                return NO_ERR;
            }
            eprintln!("aerie-loader: sec SecItemExport: RSA wrapped-PKCS8 export failed");
            return ERR_SEC_PARAM;
        }
    }
    // Otherwise the opaque round-trip blob the identity flow re-imports.
    let mut b = EXPORT_MAGIC.to_vec();
    b.extend_from_slice(&item.to_le_bytes());
    set_out(out, data_obj(&b));
    NO_ERR
}

/// Certificates in PEM text.
fn pem_certs(text: &[u8]) -> Vec<Vec<u8>> {
    use base64::Engine;
    let text = String::from_utf8_lossy(text);
    let mut out = Vec::new();
    let mut rest = &*text;
    while let Some(start) = rest.find("-----BEGIN CERTIFICATE-----") {
        let body = &rest[start + 27..];
        let Some(end) = body.find("-----END CERTIFICATE-----") else {
            break;
        };
        let b64: String = body[..end].chars().filter(|c| !c.is_whitespace()).collect();
        if let Ok(der) = base64::engine::general_purpose::STANDARD.decode(b64) {
            out.push(der);
        }
        rest = &body[end..];
    }
    out
}

#[allow(clippy::too_many_arguments)]
extern "C" fn sec_item_import(
    data: u64,
    _name: u64,
    _fmt: *mut u32,
    _ty: *mut u32,
    _flags: u32,
    _params: u64,
    _keychain: u64,
    out: *mut u64,
) -> c_int {
    let Some(b) = data_bytes(data) else {
        return ERR_SEC_PARAM;
    };
    if let Ok(p) = std::env::var("AERIE_SEC_DUMP") {
        let _ = std::fs::write(format!("{p}.import"), &b);
        eprintln!(
            "aerie-loader: sec SecItemImport {} bytes, head={:02x?}",
            b.len(),
            &b[..b.len().min(8)]
        );
    }
    let items: Vec<u64> = if b.len() == 16 && b.starts_with(EXPORT_MAGIC) {
        let k = u64::from_le_bytes(b[8..].try_into().unwrap());
        stored_keys().lock().unwrap().push(k);
        vec![k]
    } else if let Some(sk) = decrypt_pkcs8(&b, &export_passphrase(_params)) {
        // A wrapped-PKCS#8 private key round-tripped back in: decrypt it and
        // register the key so the matching identity (cert + key) can be found.
        let k = make(Item::Key(Key::Rsa(sk)));
        stored_keys().lock().unwrap().push(k);
        vec![k]
    } else if let Some(sk) = rsa_private_from_der(&b) {
        // An unencrypted private key (PKCS#1 `RSAPrivateKey` or PKCS#8
        // `PrivateKeyInfo`): .NET imports the key this way after unwrapping its
        // own PKCS#12 while assembling the identity.
        let k = make(Item::Key(Key::Rsa(sk)));
        stored_keys().lock().unwrap().push(k);
        vec![k]
    } else if cert_fields(&b).is_some() {
        vec![new_cert(b)]
    } else {
        let certs = pem_certs(&b);
        if certs.is_empty() {
            return ERR_SEC_UNKNOWN_FORMAT;
        }
        certs.into_iter().map(new_cert).collect()
    };
    set_out(
        out,
        cf::array_create(0, items.as_ptr(), items.len() as isize, 0),
    );
    NO_ERR
}

extern "C" fn sec_item_copy_matching(query: u64, out: *mut u64) -> c_int {
    set_out(out, 0);
    if !is(lookup(query, "kSecClass"), "kSecClassIdentity") {
        return ERR_SEC_ITEM_NOT_FOUND;
    }
    for c in elements(lookup(query, "kSecMatchItemList")) {
        let Some(public) = cert_der(c).and_then(cert_public) else {
            continue;
        };
        let keys = stored_keys().lock().unwrap();
        if let Some(k) = keys
            .iter()
            .find(|k| key(**k).is_some_and(|k| k.public_bytes() == public))
        {
            set_out(out, make(Item::Identity { cert: c, key: *k }));
            return NO_ERR;
        }
    }
    ERR_SEC_ITEM_NOT_FOUND
}

extern "C" fn sec_trust_settings_copy(_domain: u32, out: *mut u64) -> c_int {
    set_out(out, 0);
    ERR_SEC_NO_TRUST_SETTINGS
}

extern "C" fn sec_trust_settings_copy_trust_settings(_c: u64, _d: u32, out: *mut u64) -> c_int {
    set_out(out, 0);
    ERR_SEC_NO_TRUST_SETTINGS
}

// ---- trust ----------------------------------------------------------------

extern "C" fn sec_policy_create() -> u64 {
    make(Item::Policy)
}

extern "C" fn sec_policy_create_revocation(_flags: u64) -> u64 {
    make(Item::Policy)
}

pub(crate) struct Trust {
    /// The certificates to check, leaf first.
    certs: Vec<u64>,
    /// Roots set by the caller, in place of the system's.
    anchors: Option<Vec<Vec<u8>>>,
    /// The result, once evaluated.
    result: Option<Evaluated>,
}

struct Evaluated {
    chain: Vec<u64>,
    /// Apple's SecTrustResultType.
    result: u32,
    /// What failed, as the key Apple reports it under (on the last element).
    problem: Option<&'static str>,
}

pub(crate) fn new_trust(certs: Vec<u64>) -> u64 {
    make(Item::Trust(Mutex::new(Trust {
        certs,
        anchors: None,
        result: None,
    })))
}

fn trust(o: u64) -> Option<&'static Mutex<Trust>> {
    match item(o) {
        Some(Item::Trust(t)) => Some(t),
        _ => None,
    }
}

/// The system's root certificates (DER).
pub(crate) fn system_roots() -> &'static [Vec<u8>] {
    static ROOTS: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    ROOTS.get_or_init(|| {
        let mut roots = Vec::new();
        for f in [
            "/etc/ssl/certs/ca-certificates.crt",
            "/etc/pki/tls/certs/ca-bundle.crt",
        ] {
            if let Ok(b) = std::fs::read(f) {
                roots.extend(pem_certs(&b));
                break;
            }
        }
        for dir in [
            "/apex/com.android.conscrypt/cacerts",
            "/system/etc/security/cacerts",
        ] {
            let Ok(rd) = std::fs::read_dir(dir) else {
                continue;
            };
            for e in rd.flatten() {
                if let Ok(b) = std::fs::read(e.path()) {
                    roots.extend(pem_certs(&b));
                }
            }
            if !roots.is_empty() {
                break;
            }
        }
        if let Some(f) = std::env::var_os("AERIE_CA_FILE") {
            if let Ok(b) = std::fs::read(f) {
                roots.extend(pem_certs(&b));
            }
        }
        if roots.is_empty() {
            eprintln!("aerie-loader: no root certificates found; TLS servers will not be trusted");
        }
        roots
    })
}

/// Checks `certs` (leaf first) up to one of `roots`; the path, leaf to root.
pub(crate) fn verify_chain(
    certs: &[Vec<u8>],
    roots: &[Vec<u8>],
) -> Result<Vec<Vec<u8>>, &'static str> {
    let leaf = certs.first().ok_or("MissingIntermediate")?;
    let anchors: Vec<_> = roots
        .iter()
        .filter_map(|r| {
            webpki::anchor_from_trusted_cert(&CertificateDer::from(r.as_slice()))
                .ok()
                .map(|a| (a.to_owned(), r))
        })
        .collect();
    let trust_anchors: Vec<_> = anchors.iter().map(|(a, _)| a.clone()).collect();
    let leaf_der = CertificateDer::from(leaf.as_slice());
    let ee = webpki::EndEntityCert::try_from(&leaf_der).map_err(|_| "UnparseableExtension")?;
    let inter: Vec<CertificateDer> = certs[1..]
        .iter()
        .map(|c| CertificateDer::from(c.as_slice()))
        .collect();
    let now = UnixTime::now();
    let algs = webpki::ALL_VERIFICATION_ALGS;
    let attempt = |usage| ee.verify_for_usage(algs, &trust_anchors, &inter, now, usage, None, None);
    let path = attempt(webpki::KeyUsage::server_auth())
        .or_else(|_| attempt(webpki::KeyUsage::client_auth()))
        .map_err(|e| match e {
            webpki::Error::CertExpired { .. } | webpki::Error::CertNotValidYet { .. } => {
                "TemporalValidity"
            }
            webpki::Error::UnknownIssuer => "AnchorTrusted",
            webpki::Error::RequiredEkuNotFoundContext(_) => "KeyUsage",
            _ => "AnchorTrusted",
        })?;
    let mut chain = vec![leaf.clone()];
    chain.extend(
        path.intermediate_certificates()
            .map(|c| c.der().as_ref().to_vec()),
    );
    let anchor = path.anchor();
    if let Some((_, der)) = anchors.iter().find(|(a, _)| {
        a.subject.as_ref() == anchor.subject.as_ref()
            && a.subject_public_key_info.as_ref() == anchor.subject_public_key_info.as_ref()
    }) {
        if chain.last() != Some(der) {
            chain.push((*der).clone());
        }
    }
    Ok(chain)
}

fn evaluate(t: &mut Trust) -> &Evaluated {
    if t.result.is_none() {
        let certs: Vec<Vec<u8>> = t
            .certs
            .iter()
            .filter_map(|c| cert_der(*c).map(<[u8]>::to_vec))
            .collect();
        let roots = t.anchors.as_deref().unwrap_or(system_roots());
        t.result = Some(match verify_chain(&certs, roots) {
            Ok(chain) => Evaluated {
                chain: chain.into_iter().map(new_cert).collect(),
                // kSecTrustResultUnspecified: trusted, no explicit setting.
                result: 4,
                problem: None,
            },
            Err(problem) => {
                if std::env::var_os("AERIE_TRACE").is_some() {
                    eprintln!("  SecTrust: not trusted ({problem})");
                }
                Evaluated {
                    chain: t.certs.clone(),
                    // kSecTrustResultRecoverableTrustFailure.
                    result: 5,
                    problem: Some(problem),
                }
            }
        });
    }
    t.result.as_ref().unwrap()
}

extern "C" fn sec_trust_create_with_certificates(
    certs: u64,
    _policies: u64,
    out: *mut u64,
) -> c_int {
    let certs = elements(certs);
    if certs.is_empty() {
        return ERR_SEC_PARAM;
    }
    set_out(out, new_trust(certs));
    NO_ERR
}

extern "C" fn sec_trust_set_anchor_certificates(t: u64, anchors: u64) -> c_int {
    let Some(t) = trust(t) else {
        return ERR_SEC_PARAM;
    };
    let mut t = t.lock().unwrap();
    t.anchors = Some(
        elements(anchors)
            .into_iter()
            .filter_map(|c| cert_der(c).map(<[u8]>::to_vec))
            .collect(),
    );
    t.result = None;
    NO_ERR
}

extern "C" fn sec_trust_set_option(_t: u64, _v: u64) -> c_int {
    NO_ERR
}

extern "C" fn sec_trust_evaluate_with_error(t: u64, err: *mut u64) -> bool {
    set_out(err, 0);
    trust(t).is_some_and(|t| evaluate(&mut t.lock().unwrap()).problem.is_none())
}

extern "C" fn sec_trust_get_trust_result(t: u64, out: *mut u32) -> c_int {
    let Some(t) = trust(t) else {
        return ERR_SEC_PARAM;
    };
    let r = evaluate(&mut t.lock().unwrap()).result;
    if !out.is_null() {
        unsafe { *out = r };
    }
    NO_ERR
}

extern "C" fn sec_trust_get_certificate_count(t: u64) -> isize {
    trust(t).map_or(0, |t| evaluate(&mut t.lock().unwrap()).chain.len() as isize)
}

extern "C" fn sec_trust_get_certificate_at_index(t: u64, i: isize) -> u64 {
    trust(t).map_or(0, |t| {
        evaluate(&mut t.lock().unwrap())
            .chain
            .get(i as usize)
            .copied()
            .unwrap_or(0)
    })
}

extern "C" fn sec_trust_copy_result(t: u64) -> u64 {
    let Some(t) = trust(t) else { return 0 };
    let mut t = t.lock().unwrap();
    let e = evaluate(&mut t);
    let details: Vec<u64> = (0..e.chain.len())
        .map(|i| {
            let d = cf::dictionary_create_mutable(0, 0, 0, 0);
            if i + 1 == e.chain.len() {
                if let Some(p) = e.problem {
                    cf::dictionary_set_value(d, string(p), cf::boolean(false));
                }
            }
            d
        })
        .collect();
    let arr = cf::array_create(0, details.as_ptr(), details.len() as isize, 0);
    let out = cf::dictionary_create_mutable(0, 0, 0, 0);
    cf::dictionary_set_value(out, string("TrustResultDetails"), arr);
    out
}

pub fn resolve(name: &str) -> Option<u64> {
    let bare = name.strip_prefix('_').unwrap_or(name);
    if bare.starts_with("kSec") && constant_text(bare).is_some() {
        return Some(cf::variable(constant(bare)));
    }
    match super::host_name(name) {
        "SecKeyCreateRandomKey" => crate::addr!(sec_key_create_random_key),
        "SecKeyCopyPublicKey" => crate::addr!(sec_key_copy_public_key),
        "SecKeyCopyExternalRepresentation" => crate::addr!(sec_key_copy_external_representation),
        "SecKeyCreateWithData" => crate::addr!(sec_key_create_with_data),
        "SecKeyCopyAttributes" => crate::addr!(sec_key_copy_attributes),
        "SecKeyGetBlockSize" => crate::addr!(sec_key_get_block_size),
        "SecKeyCreateSignature" => crate::addr!(sec_key_create_signature),
        "SecKeyGetTypeID" => crate::addr!(key_type_id),
        "SecCertificateCreateWithData" => crate::addr!(sec_certificate_create_with_data),
        "SecCertificateCopyData" => crate::addr!(sec_certificate_copy_data),
        "SecCertificateCopySubjectSummary" => crate::addr!(sec_certificate_copy_subject_summary),
        "SecCertificateCopyKey" => crate::addr!(sec_certificate_copy_key),
        "SecCertificateGetTypeID" => crate::addr!(cert_type_id),
        "SecIdentityGetTypeID" => crate::addr!(identity_type_id),
        "SecTrustGetTypeID" => crate::addr!(trust_type_id),
        "SecIdentityCopyCertificate" => crate::addr!(sec_identity_copy_certificate),
        "SecIdentityCopyPrivateKey" => crate::addr!(sec_identity_copy_private_key),
        "SecCopyErrorMessageString" => crate::addr!(sec_copy_error_message_string),
        "SecKeychainCreate" => crate::addr!(sec_keychain_create),
        "SecKeychainOpen" => crate::addr!(sec_keychain_open),
        "SecKeychainCopyDefault" => crate::addr!(sec_keychain_copy_default),
        "SecKeychainDelete"
        | "SecKeychainUnlock"
        | "SecKeychainSetSettings"
        | "SecCertificateAddToKeychain"
        | "SecItemDelete" => crate::addr!(sec_ok),
        "SecKeychainItemCopyKeychain" => crate::addr!(sec_keychain_item_copy_keychain),
        "SecItemExport" => crate::addr!(sec_item_export),
        "SecItemImport" => crate::addr!(sec_item_import),
        "SecItemCopyMatching" => crate::addr!(sec_item_copy_matching),
        "SecTrustSettingsCopyCertificates" => crate::addr!(sec_trust_settings_copy),
        "SecTrustSettingsCopyTrustSettings" => {
            crate::addr!(sec_trust_settings_copy_trust_settings)
        }
        "SecPolicyCreateBasicX509" => crate::addr!(sec_policy_create),
        "SecPolicyCreateRevocation" => crate::addr!(sec_policy_create_revocation),
        "SecTrustCreateWithCertificates" => crate::addr!(sec_trust_create_with_certificates),
        "SecTrustSetAnchorCertificates" => crate::addr!(sec_trust_set_anchor_certificates),
        "SecTrustSetVerifyDate" | "SecTrustSetNetworkFetchAllowed" => {
            crate::addr!(sec_trust_set_option)
        }
        "SecTrustEvaluateWithError" => crate::addr!(sec_trust_evaluate_with_error),
        "SecTrustGetTrustResult" => crate::addr!(sec_trust_get_trust_result),
        "SecTrustGetCertificateCount" => crate::addr!(sec_trust_get_certificate_count),
        "SecTrustGetCertificateAtIndex" => crate::addr!(sec_trust_get_certificate_at_index),
        "SecTrustCopyResult" => crate::addr!(sec_trust_copy_result),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attrs(bits: i64) -> u64 {
        let d = cf::dictionary_create_mutable(0, 0, 0, 0);
        cf::dictionary_set_value(
            d,
            constant("kSecAttrKeyType"),
            constant("kSecAttrKeyTypeEC"),
        );
        let n = object(class("NSNumber"), Kind::Num(bits));
        cf::dictionary_set_value(d, constant("kSecAttrKeySizeInBits"), n);
        d
    }

    #[test]
    fn ec_keys_round_trip_and_sign() {
        for bits in [256, 384] {
            let sk = sec_key_create_random_key(attrs(bits), std::ptr::null_mut());
            assert_ne!(sk, 0);
            let pk = sec_key_copy_public_key(sk);
            let ext = data_bytes(sec_key_copy_external_representation(
                sk,
                std::ptr::null_mut(),
            ))
            .unwrap();
            let n = bits as usize / 8;
            assert_eq!(ext.len(), 1 + 3 * n);
            // Back in as a private key: the same public part.
            let a = cf::dictionary_create_mutable(0, 0, 0, 0);
            cf::dictionary_set_value(
                a,
                constant("kSecAttrKeyType"),
                constant("kSecAttrKeyTypeEC"),
            );
            cf::dictionary_set_value(
                a,
                constant("kSecAttrKeyClass"),
                constant("kSecAttrKeyClassPrivate"),
            );
            let again = sec_key_create_with_data(data_obj(&ext), a, std::ptr::null_mut());
            assert_eq!(
                key(again).unwrap().public_bytes(),
                key(pk).unwrap().public_bytes()
            );
            let sig = sec_key_create_signature(
                sk,
                constant("kSecKeyAlgorithmECDSASignatureDigestX962"),
                data_obj(&[7u8; 32]),
                std::ptr::null_mut(),
            );
            assert!(data_bytes(sig).is_some_and(|s| s[0] == 0x30));
        }
    }

    #[test]
    fn identity_is_found_from_exported_key() {
        // A self-signed certificate for a key made here.
        let sk = sec_key_create_random_key(attrs(256), std::ptr::null_mut());
        let Key::P256(Some(signing), _) = key(sk).unwrap() else {
            panic!()
        };
        let pkcs8 = p256::pkcs8::EncodePrivateKey::to_pkcs8_der(signing).unwrap();
        let kp = rcgen::KeyPair::try_from(pkcs8.as_bytes()).unwrap();
        let cert = rcgen::CertificateParams::new(vec!["aerie.test".into()])
            .unwrap()
            .self_signed(&kp)
            .unwrap();
        let c = sec_certificate_create_with_data(0, data_obj(cert.der()));
        assert_ne!(c, 0);
        assert_eq!(
            cert_der(c).and_then(cert_public),
            Some(key(sk).unwrap().public_bytes())
        );
        let mut exported = 0;
        assert_eq!(sec_item_export(sk, 0, 0, 0, &mut exported), NO_ERR);
        let mut items = 0;
        let r = sec_item_import(
            exported,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            0,
            0,
            &mut items,
        );
        assert_eq!(r, NO_ERR);
        let q = cf::dictionary_create_mutable(0, 0, 0, 0);
        cf::dictionary_set_value(q, constant("kSecClass"), constant("kSecClassIdentity"));
        let list = [c];
        cf::dictionary_set_value(
            q,
            constant("kSecMatchItemList"),
            cf::array_create(0, list.as_ptr(), 1, 0),
        );
        let mut id = 0;
        assert_eq!(sec_item_copy_matching(q, &mut id), NO_ERR);
        let mut back = 0;
        assert_eq!(sec_identity_copy_private_key(id, &mut back), NO_ERR);
        assert_eq!(back, sk);
        // Trusted only once it is an anchor.
        let t = new_trust(vec![c]);
        assert!(!sec_trust_evaluate_with_error(t, std::ptr::null_mut()));
        let anchors = cf::array_create(0, list.as_ptr(), 1, 0);
        sec_trust_set_anchor_certificates(t, anchors);
        assert_eq!(
            common_name(cert_fields(cert.der()).unwrap().0).as_deref(),
            Some("rcgen self signed cert")
        );
        let _ = sec_trust_evaluate_with_error(t, std::ptr::null_mut());
    }
}
