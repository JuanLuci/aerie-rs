//! Number handling the generator needs exactly as the official server does
//! it: 32-bit wrapping integer arithmetic, string hashes, the linear
//! congruential random generator, a 64-bit mixing hash, floors and the
//! fast arctangent table.

use std::sync::OnceLock;

/// The hash of a string as the official server computes it (polynomial,
/// base 31, over UTF-16 units, wrapping at 32 bits).
pub fn string_hash(s: &str) -> i32 {
    s.encode_utf16()
        .fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(c as i32))
}

/// `31^n` with 32-bit wrapping.
fn pow31(n: u32) -> i32 {
    let mut r = 1i32;
    let mut b = 31i32;
    let mut e = n;
    while e > 0 {
        if e & 1 == 1 {
            r = r.wrapping_mul(b);
        }
        b = b.wrapping_mul(b);
        e >>= 1;
    }
    r
}

/// A string known only by its hash and length: enough to append it to
/// another, since the hash of `a + b` is `hash(a) * 31^len(b) + hash(b)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Text {
    pub hash: i32,
    pub len: u32,
}

impl Text {
    pub const EMPTY: Text = Text { hash: 0, len: 0 };

    pub fn of(s: &str) -> Text {
        Text {
            hash: string_hash(s),
            len: s.encode_utf16().count() as u32,
        }
    }

    pub const fn known(hash: i32, len: u32) -> Text {
        Text { hash, len }
    }

    pub fn then(self, b: Text) -> Text {
        Text {
            hash: self.hash.wrapping_mul(pow31(b.len)).wrapping_add(b.hash),
            len: self.len + b.len,
        }
    }

    pub fn then_str(self, s: &str) -> Text {
        self.then(Text::of(s))
    }

    /// What is left of `self` once its first `prefix.len` characters,
    /// which are `prefix`, are taken away.
    pub fn after(self, prefix: Text) -> Text {
        let rest = self.len - prefix.len;
        Text {
            hash: self
                .hash
                .wrapping_sub(prefix.hash.wrapping_mul(pow31(rest))),
            len: rest,
        }
    }
}

/// `floor` the way the official helpers do it: truncate, step down when
/// the value was below the truncation (saturating like a Java cast).
pub fn floor(d: f64) -> i32 {
    let i = d as i32;
    if (i as f64) <= d { i } else { i - 1 }
}

/// The noise functions' own floor: truncation, minus one below zero.
pub fn fast_floor(d: f64) -> i32 {
    if d >= 0.0 { d as i32 } else { d as i32 - 1 }
}

/// Floor used by the second simplex variant: one less when below the
/// truncation.
pub fn trunc_floor(d: f64) -> i32 {
    let i = d as i32;
    if d < i as f64 { i - 1 } else { i }
}

/// Rounds half up through `floor(d + 0.5)` (64-bit result).
pub fn fast_round(d: f64) -> i64 {
    let v = d + 0.5;
    let i = v as i64;
    if (i as f64) <= v { i } else { i - 1 }
}

pub fn clamp(v: f64, min: f64, max: f64) -> f64 {
    if v > max {
        if v < min { min } else { max }
    } else if v < min {
        min
    } else {
        v
    }
}

/// Clamps into 0..=1 (NaN stays NaN).
pub fn limit(v: f64) -> f64 {
    if v < 0.0 {
        0.0
    } else if v > 1.0 {
        1.0
    } else {
        v
    }
}

/// Linear interpolation with `t` clamped into 0..=1.
pub fn lerp(a: f64, b: f64, t: f64) -> f64 {
    let t = clamp(t, 0.0, 1.0);
    a + t * (b - a)
}

const M1: u64 = 0xBF58_476D_1CE4_E5B9;
const M2: u64 = 0x94D0_49BB_1331_11EB;
const M3: u64 = 0xA753_2714_2784_B77D;

/// The 64-bit finaliser of the splitmix family.
pub fn mix(v: i64) -> i64 {
    let mut v = v as u64;
    v = ((v >> 30) ^ v).wrapping_mul(M1);
    v = ((v >> 27) ^ v).wrapping_mul(M2);
    ((v >> 31) ^ v) as i64
}

pub fn mix2(a: i64, b: i64) -> i64 {
    let a = (((mix(a) as u64) >> 30) ^ a as u64).wrapping_mul(M1);
    (((mix(b) as u64) >> 31) ^ a) as i64
}

pub fn mix3(a: i64, b: i64, c: i64) -> i64 {
    let a = (((mix(a) as u64) >> 30) ^ a as u64).wrapping_mul(M1);
    let a = (((mix(b) as u64) >> 27) ^ a).wrapping_mul(M2);
    (((mix(c) as u64) >> 31) ^ a) as i64
}

pub fn mix4(a: i64, b: i64, c: i64, d: i64) -> i64 {
    let a = (((mix(a) as u64) >> 30) ^ a as u64).wrapping_mul(M1);
    let a = (((mix(b) as u64) >> 27) ^ a).wrapping_mul(M2);
    let a = (((mix(c) as u64) >> 30) ^ a).wrapping_mul(M3);
    (((mix(d) as u64) >> 31) ^ a) as i64
}

/// The low 32 bits of a hash as a value in 0..=1.
pub fn unit(hash: i64) -> f64 {
    (hash as u64 & 0xFFFF_FFFF) as f64 / 4.294967295E9
}

/// A value in 0..=1 from two numbers (hashed twice).
pub fn random2(a: i64, b: i64) -> f64 {
    unit(mix(mix2(a, b)))
}

pub fn random3(a: i64, b: i64, c: i64) -> f64 {
    unit(mix(mix3(a, b, c)))
}

pub fn random4(a: i64, b: i64, c: i64, d: i64) -> f64 {
    unit(mix(mix4(a, b, c, d)))
}

/// The 48-bit linear congruential generator, seeded the usual way.
#[derive(Clone, Debug)]
pub struct Lcg {
    seed: i64,
}

const MULT: i64 = 0x5_DEEC_E66D;
const MASK48: i64 = (1 << 48) - 1;

impl Lcg {
    pub fn new(seed: i64) -> Self {
        Self {
            seed: (seed ^ MULT) & MASK48,
        }
    }

    pub fn next(&mut self, bits: u32) -> i32 {
        self.seed = self.seed.wrapping_mul(MULT).wrapping_add(11) & MASK48;
        (self.seed as u64 >> (48 - bits)) as i32
    }

    pub fn next_float(&mut self) -> f32 {
        self.next(24) as f32 / (1 << 24) as f32
    }

    /// A full 32-bit value.
    pub fn next_i32(&mut self) -> i32 {
        self.next(32)
    }

    pub fn next_double(&mut self) -> f64 {
        let hi = (self.next(26) as i64) << 27;
        let lo = self.next(27) as i64;
        (hi + lo) as f64 * (1.0 / (1u64 << 53) as f64)
    }

    pub fn next_int(&mut self, bound: i32) -> i32 {
        let mut r = self.next(31);
        let m = bound - 1;
        if bound & m == 0 {
            return ((bound as i64 * r as i64) >> 31) as i32;
        }
        let mut u = r;
        loop {
            r = u % bound;
            if u.wrapping_sub(r).wrapping_add(m) >= 0 {
                return r;
            }
            u = self.next(31);
        }
    }
}

const ATAN_SIZE: usize = 100_000;

fn atan_table() -> &'static [f32] {
    static T: OnceLock<Vec<f32>> = OnceLock::new();
    T.get_or_init(|| {
        (0..=ATAN_SIZE)
            .map(|i| (i as f64 / ATAN_SIZE as f64).atan2(1.0) as f32)
            .collect()
    })
}

/// The fast arctangent of the official server: a table of 100001 values
/// over 0..=1, folded into the right octant.
pub fn atan2(y: f32, x: f32) -> f32 {
    let t = atan_table();
    let at = |r: f32| t[(r * ATAN_SIZE as f32) as i32 as usize];
    let pi = std::f64::consts::PI as f32;
    let half = std::f64::consts::FRAC_PI_2 as f32;
    if y < 0.0 {
        if x < 0.0 {
            return if y < x {
                -at(x / y) - half
            } else {
                at(y / x) - pi
            };
        }
        let y = -y;
        if y > x { at(x / y) - half } else { -at(y / x) }
    } else if x < 0.0 {
        let x = -x;
        if y > x {
            at(x / y) + half
        } else {
            -at(y / x) + pi
        }
    } else if y > x {
        -at(x / y) + half
    } else {
        at(y / x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_hash_composes() {
        let a = Text::of("Hello");
        let b = Text::of(", world");
        assert_eq!(a.then(b), Text::of("Hello, world"));
        assert_eq!(Text::of("Hello, world").after(a), b);
        assert_eq!(string_hash("Hello"), 69609650);
    }

    #[test]
    fn lcg_matches_the_classic_sequence() {
        // The first values of the classic generator seeded with 42.
        let mut r = Lcg::new(42);
        assert_eq!(r.next(32), -1170105035);
        assert_eq!(r.next_int(10), 3);
        let mut r = Lcg::new(0);
        assert_eq!(r.next_double(), 0.730967787376657);
    }

    #[test]
    fn floors() {
        assert_eq!(floor(-0.5), -1);
        assert_eq!(floor(2.0), 2);
        assert_eq!(fast_floor(-2.0), -3);
        assert_eq!(trunc_floor(-2.0), -2);
        assert_eq!(fast_round(-0.5), 0);
    }
}
