//! The two gradient noise functions the generator uses, as plain functions
//! of a seed and a position. Both return values in about -1..1.
//!
//! - [`simplex2`]/[`simplex3`]: simplex noise on a skewed grid, gradients
//!   picked by a small integer hash of the corner (the scheme of the
//!   FastNoise library).
//! - [`open2`]/[`open3`]: the "OpenSimplex" algorithm (public domain, by
//!   Kurt Spencer) with the same corner hash choosing its gradients instead
//!   of a permutation table.
//!
//! The order of every sum matters for the result to the bit, so it follows
//! the published algorithms step by step.

use super::java::{fast_floor, trunc_floor};

/// The corner hash both functions use (wrapping 32-bit arithmetic).
fn hash2(seed: i32, x: i32, y: i32) -> i32 {
    let mut h = seed;
    h ^= 1619i32.wrapping_mul(x);
    h ^= 31337i32.wrapping_mul(y);
    h = h.wrapping_mul(h).wrapping_mul(h).wrapping_mul(60493);
    (h >> 13) ^ h
}

fn hash3(seed: i32, x: i32, y: i32, z: i32) -> i32 {
    let mut h = seed;
    h ^= 1619i32.wrapping_mul(x);
    h ^= 31337i32.wrapping_mul(y);
    h ^= 6971i32.wrapping_mul(z);
    h = h.wrapping_mul(h).wrapping_mul(h).wrapping_mul(60493);
    (h >> 13) ^ h
}

const GRAD2: [(f64, f64); 8] = [
    (-1.0, -1.0),
    (1.0, -1.0),
    (-1.0, 1.0),
    (1.0, 1.0),
    (0.0, -1.0),
    (-1.0, 0.0),
    (0.0, 1.0),
    (1.0, 0.0),
];

const GRAD3: [(f64, f64, f64); 16] = [
    (1.0, 1.0, 0.0),
    (-1.0, 1.0, 0.0),
    (1.0, -1.0, 0.0),
    (-1.0, -1.0, 0.0),
    (1.0, 0.0, 1.0),
    (-1.0, 0.0, 1.0),
    (1.0, 0.0, -1.0),
    (-1.0, 0.0, -1.0),
    (0.0, 1.0, 1.0),
    (0.0, -1.0, 1.0),
    (0.0, 1.0, -1.0),
    (0.0, -1.0, -1.0),
    (1.0, 1.0, 0.0),
    (0.0, -1.0, 1.0),
    (-1.0, 1.0, 0.0),
    (0.0, -1.0, -1.0),
];

fn grad2(seed: i32, x: i32, y: i32, xd: f64, yd: f64) -> f64 {
    let g = GRAD2[(hash2(seed, x, y) & 7) as usize];
    xd * g.0 + yd * g.1
}

fn grad3(seed: i32, x: i32, y: i32, z: i32, xd: f64, yd: f64, zd: f64) -> f64 {
    let g = GRAD3[(hash3(seed, x, y, z) & 15) as usize];
    xd * g.0 + yd * g.1 + zd * g.2
}

pub fn simplex2(seed: i32, x: f64, y: f64) -> f64 {
    let mut t = (x + y) * 0.5;
    let i = fast_floor(x + t);
    let j = fast_floor(y + t);
    t = (i.wrapping_add(j)) as f64 * 0.25;
    let x0 = x - (i as f64 - t);
    let y0 = y - (j as f64 - t);
    let (i1, j1) = if x0 > y0 { (1, 0) } else { (0, 1) };
    let corner = |t: f64, ci: i32, cj: i32, dx: f64, dy: f64| {
        if t < 0.0 {
            0.0
        } else {
            let t = t * t;
            t * t * grad2(seed, ci, cj, dx, dy)
        }
    };
    let n0 = corner(0.5 - x0 * x0 - y0 * y0, i, j, x0, y0);
    let x1 = x0 - i1 as f64 + 0.25;
    let y1 = y0 - j1 as f64 + 0.25;
    let n1 = corner(
        0.5 - x1 * x1 - y1 * y1,
        i.wrapping_add(i1),
        j.wrapping_add(j1),
        x1,
        y1,
    );
    let x2 = x0 + -0.5;
    let y2 = y0 + -0.5;
    let n2 = corner(
        0.5 - x2 * x2 - y2 * y2,
        i.wrapping_add(1),
        j.wrapping_add(1),
        x2,
        y2,
    );
    50.0 * (n0 + n1 + n2)
}

pub fn simplex3(seed: i32, x: f64, y: f64, z: f64) -> f64 {
    const G3: f64 = 1.0 / 6.0;
    const G32: f64 = 1.0 / 3.0;
    let mut t = (x + y + z) * (1.0 / 3.0);
    let i = fast_floor(x + t);
    let j = fast_floor(y + t);
    let k = fast_floor(z + t);
    t = (i.wrapping_add(j).wrapping_add(k)) as f64 * G3;
    let x0 = x - (i as f64 - t);
    let y0 = y - (j as f64 - t);
    let z0 = z - (k as f64 - t);
    let (i1, j1, k1, i2, j2, k2) = if x0 >= y0 {
        if y0 >= z0 {
            (1, 0, 0, 1, 1, 0)
        } else if x0 >= z0 {
            (1, 0, 0, 1, 0, 1)
        } else {
            (0, 0, 1, 1, 0, 1)
        }
    } else if y0 < z0 {
        (0, 0, 1, 0, 1, 1)
    } else if x0 < z0 {
        (0, 1, 0, 0, 1, 1)
    } else {
        (0, 1, 0, 1, 1, 0)
    };
    let x1 = x0 - i1 as f64 + G3;
    let y1 = y0 - j1 as f64 + G3;
    let z1 = z0 - k1 as f64 + G3;
    let x2 = x0 - i2 as f64 + G32;
    let y2 = y0 - j2 as f64 + G32;
    let z2 = z0 - k2 as f64 + G32;
    let x3 = x0 + -0.5;
    let y3 = y0 + -0.5;
    let z3 = z0 + -0.5;
    let corner = |dx: f64, dy: f64, dz: f64, ci: i32, cj: i32, ck: i32| {
        let t = 0.6 - dx * dx - dy * dy - dz * dz;
        if t < 0.0 {
            0.0
        } else {
            let t = t * t;
            t * t * grad3(seed, ci, cj, ck, dx, dy, dz)
        }
    };
    let n0 = corner(x0, y0, z0, i, j, k);
    let n1 = corner(
        x1,
        y1,
        z1,
        i.wrapping_add(i1),
        j.wrapping_add(j1),
        k.wrapping_add(k1),
    );
    let n2 = corner(
        x2,
        y2,
        z2,
        i.wrapping_add(i2),
        j.wrapping_add(j2),
        k.wrapping_add(k2),
    );
    let n3 = corner(
        x3,
        y3,
        z3,
        i.wrapping_add(1),
        j.wrapping_add(1),
        k.wrapping_add(1),
    );
    32.0 * (n0 + n1 + n2 + n3)
}

const OPEN_GRAD2: [(f64, f64); 8] = [
    (5.0, 2.0),
    (2.0, 5.0),
    (-5.0, 2.0),
    (-2.0, 5.0),
    (5.0, -2.0),
    (2.0, -5.0),
    (-5.0, -2.0),
    (-2.0, -5.0),
];

const OPEN_GRAD3: [(f64, f64, f64); 24] = [
    (-11.0, 4.0, 4.0),
    (-4.0, 11.0, 4.0),
    (-4.0, 4.0, 11.0),
    (11.0, 4.0, 4.0),
    (4.0, 11.0, 4.0),
    (4.0, 4.0, 11.0),
    (-11.0, -4.0, 4.0),
    (-4.0, -11.0, 4.0),
    (-4.0, -4.0, 11.0),
    (11.0, -4.0, 4.0),
    (4.0, -11.0, 4.0),
    (4.0, -4.0, 11.0),
    (-11.0, 4.0, -4.0),
    (-4.0, 11.0, -4.0),
    (-4.0, 4.0, -11.0),
    (11.0, 4.0, -4.0),
    (4.0, 11.0, -4.0),
    (4.0, 4.0, -11.0),
    (-11.0, -4.0, -4.0),
    (-4.0, -11.0, -4.0),
    (-4.0, -4.0, -11.0),
    (11.0, -4.0, -4.0),
    (4.0, -11.0, -4.0),
    (4.0, -4.0, -11.0),
];

fn extrapolate2(seed: i32, x: i32, y: i32, dx: f64, dy: f64) -> f64 {
    let g = OPEN_GRAD2[(hash2(seed, x, y) & 7) as usize];
    dx * g.0 + dy * g.1
}

fn extrapolate3(seed: i32, x: i32, y: i32, z: i32, dx: f64, dy: f64, dz: f64) -> f64 {
    let g = OPEN_GRAD3[hash3(seed, x, y, z).rem_euclid(24) as usize];
    dx * g.0 + dy * g.1 + dz * g.2
}

const STRETCH2: f64 = -0.211324865405187;
const SQUISH2: f64 = 0.366025403784439;
const STRETCH3: f64 = -1.0 / 6.0;
const SQUISH3: f64 = 1.0 / 3.0;

pub fn open2(seed: i32, x: f64, y: f64) -> f64 {
    let stretch = (x + y) * STRETCH2;
    let xs = x + stretch;
    let ys = y + stretch;
    let mut xsb = trunc_floor(xs);
    let mut ysb = trunc_floor(ys);
    let squish = (xsb.wrapping_add(ysb)) as f64 * SQUISH2;
    let xb = xsb as f64 + squish;
    let yb = ysb as f64 + squish;
    let xins = xs - xsb as f64;
    let yins = ys - ysb as f64;
    let in_sum = xins + yins;
    let mut dx0 = x - xb;
    let mut dy0 = y - yb;
    let mut value = 0.0;
    let add = |v: &mut f64, dx: f64, dy: f64, px: i32, py: i32| {
        let a = 2.0 - dx * dx - dy * dy;
        if a > 0.0 {
            let a = a * a;
            *v += a * a * extrapolate2(seed, px, py, dx, dy);
        }
    };
    let dx1 = dx0 - 1.0 - SQUISH2;
    let dy1 = dy0 - 0.0 - SQUISH2;
    add(&mut value, dx1, dy1, xsb.wrapping_add(1), ysb);
    let dx2 = dx0 - 0.0 - SQUISH2;
    let dy2 = dy0 - 1.0 - SQUISH2;
    add(&mut value, dx2, dy2, xsb, ysb.wrapping_add(1));
    let (xv, yv, dxe, dye);
    if in_sum <= 1.0 {
        let zins = 1.0 - in_sum;
        if !(zins > xins) && !(zins > yins) {
            xv = xsb.wrapping_add(1);
            yv = ysb.wrapping_add(1);
            dxe = dx0 - 1.0 - 2.0 * SQUISH2;
            dye = dy0 - 1.0 - 2.0 * SQUISH2;
        } else if xins > yins {
            xv = xsb.wrapping_add(1);
            yv = ysb.wrapping_sub(1);
            dxe = dx0 - 1.0;
            dye = dy0 + 1.0;
        } else {
            xv = xsb.wrapping_sub(1);
            yv = ysb.wrapping_add(1);
            dxe = dx0 + 1.0;
            dye = dy0 - 1.0;
        }
    } else {
        let zins = 2.0 - in_sum;
        if !(zins < xins) && !(zins < yins) {
            dxe = dx0;
            dye = dy0;
            xv = xsb;
            yv = ysb;
        } else if xins > yins {
            xv = xsb.wrapping_add(2);
            yv = ysb;
            dxe = dx0 - 2.0 - 2.0 * SQUISH2;
            dye = dy0 + 0.0 - 2.0 * SQUISH2;
        } else {
            xv = xsb;
            yv = ysb.wrapping_add(2);
            dxe = dx0 + 0.0 - 2.0 * SQUISH2;
            dye = dy0 - 2.0 - 2.0 * SQUISH2;
        }
        xsb = xsb.wrapping_add(1);
        ysb = ysb.wrapping_add(1);
        dx0 = dx0 - 1.0 - 2.0 * SQUISH2;
        dy0 = dy0 - 1.0 - 2.0 * SQUISH2;
    }
    add(&mut value, dx0, dy0, xsb, ysb);
    add(&mut value, dxe, dye, xv, yv);
    value / 47.0
}

pub fn open3(seed: i32, x: f64, y: f64, z: f64) -> f64 {
    let s2 = 2.0 * SQUISH3;
    let stretch = (x + y + z) * STRETCH3;
    let xs = x + stretch;
    let ys = y + stretch;
    let zs = z + stretch;
    let xsb = trunc_floor(xs);
    let ysb = trunc_floor(ys);
    let zsb = trunc_floor(zs);
    let squish = (xsb.wrapping_add(ysb).wrapping_add(zsb)) as f64 * SQUISH3;
    let xb = xsb as f64 + squish;
    let yb = ysb as f64 + squish;
    let zb = zsb as f64 + squish;
    let xins = xs - xsb as f64;
    let yins = ys - ysb as f64;
    let zins = zs - zsb as f64;
    let in_sum = xins + yins + zins;
    let mut dx0 = x - xb;
    let mut dy0 = y - yb;
    let mut dz0 = z - zb;
    let mut value = 0.0;
    let add = |v: &mut f64, dx: f64, dy: f64, dz: f64, px: i32, py: i32, pz: i32| {
        let a = 2.0 - dx * dx - dy * dy - dz * dz;
        if a > 0.0 {
            let a = a * a;
            *v += a * a * extrapolate3(seed, px, py, pz, dx, dy, dz);
        }
    };
    let (xv0, mut yv0, zv0, mut xv1, mut yv1, mut zv1);
    let (dxe0, mut dye0, dze0, mut dxe1, mut dye1, mut dze1);
    let w = |a: i32, b: i32| a.wrapping_add(b);

    if in_sum <= 1.0 {
        // Inside the tetrahedron at (0,0,0).
        let mut a_point: u8 = 0x01;
        let mut a_score = xins;
        let mut b_point: u8 = 0x02;
        let mut b_score = yins;
        if a_score >= b_score && zins > b_score {
            b_score = zins;
            b_point = 0x04;
        } else if a_score < b_score && zins > a_score {
            a_score = zins;
            a_point = 0x04;
        }
        let wins = 1.0 - in_sum;
        if !(wins > a_score) && !(wins > b_score) {
            let c = a_point | b_point;
            if c & 0x01 == 0 {
                xv0 = xsb;
                xv1 = w(xsb, -1);
                dxe0 = dx0 - s2;
                dxe1 = dx0 + 1.0 - SQUISH3;
            } else {
                xv0 = w(xsb, 1);
                xv1 = xv0;
                dxe0 = dx0 - 1.0 - s2;
                dxe1 = dx0 - 1.0 - SQUISH3;
            }
            if c & 0x02 == 0 {
                yv0 = ysb;
                yv1 = w(ysb, -1);
                dye0 = dy0 - s2;
                dye1 = dy0 + 1.0 - SQUISH3;
            } else {
                yv0 = w(ysb, 1);
                yv1 = yv0;
                dye0 = dy0 - 1.0 - s2;
                dye1 = dy0 - 1.0 - SQUISH3;
            }
            if c & 0x04 == 0 {
                zv0 = zsb;
                zv1 = w(zsb, -1);
                dze0 = dz0 - s2;
                dze1 = dz0 + 1.0 - SQUISH3;
            } else {
                zv0 = w(zsb, 1);
                zv1 = zv0;
                dze0 = dz0 - 1.0 - s2;
                dze1 = dz0 - 1.0 - SQUISH3;
            }
        } else {
            let c = if b_score > a_score { b_point } else { a_point };
            if c & 0x01 == 0 {
                xv0 = w(xsb, -1);
                xv1 = xsb;
                dxe0 = dx0 + 1.0;
                dxe1 = dx0;
            } else {
                xv0 = w(xsb, 1);
                xv1 = xv0;
                dxe0 = dx0 - 1.0;
                dxe1 = dxe0;
            }
            if c & 0x02 == 0 {
                yv0 = ysb;
                yv1 = ysb;
                dye0 = dy0;
                dye1 = dy0;
                if c & 0x01 == 0 {
                    yv1 = w(yv1, -1);
                    dye1 += 1.0;
                } else {
                    yv0 = w(yv0, -1);
                    dye0 += 1.0;
                }
            } else {
                yv0 = w(ysb, 1);
                yv1 = yv0;
                dye0 = dy0 - 1.0;
                dye1 = dye0;
            }
            if c & 0x04 == 0 {
                zv0 = zsb;
                zv1 = w(zsb, -1);
                dze0 = dz0;
                dze1 = dz0 + 1.0;
            } else {
                zv0 = w(zsb, 1);
                zv1 = zv0;
                dze0 = dz0 - 1.0;
                dze1 = dze0;
            }
        }
        add(&mut value, dx0, dy0, dz0, xsb, ysb, zsb);
        let dx1 = dx0 - 1.0 - SQUISH3;
        let dy1 = dy0 - 0.0 - SQUISH3;
        let dz1 = dz0 - 0.0 - SQUISH3;
        add(&mut value, dx1, dy1, dz1, w(xsb, 1), ysb, zsb);
        let dx2 = dx0 - 0.0 - SQUISH3;
        let dy2 = dy0 - 1.0 - SQUISH3;
        let dz2 = dz1;
        add(&mut value, dx2, dy2, dz2, xsb, w(ysb, 1), zsb);
        let dx3 = dx2;
        let dy3 = dy1;
        let dz3 = dz0 - 1.0 - SQUISH3;
        add(&mut value, dx3, dy3, dz3, xsb, ysb, w(zsb, 1));
    } else if in_sum >= 2.0 {
        // Inside the tetrahedron at (1,1,1).
        let mut a_point: u8 = 0x06;
        let mut a_score = xins;
        let mut b_point: u8 = 0x05;
        let mut b_score = yins;
        if a_score <= b_score && zins < b_score {
            b_score = zins;
            b_point = 0x03;
        } else if a_score > b_score && zins < a_score {
            a_score = zins;
            a_point = 0x03;
        }
        let wins = 3.0 - in_sum;
        if !(wins < a_score) && !(wins < b_score) {
            let c = a_point & b_point;
            if c & 0x01 != 0 {
                xv0 = w(xsb, 1);
                xv1 = w(xsb, 2);
                dxe0 = dx0 - 1.0 - SQUISH3;
                dxe1 = dx0 - 2.0 - s2;
            } else {
                xv0 = xsb;
                xv1 = xsb;
                dxe0 = dx0 - SQUISH3;
                dxe1 = dx0 - s2;
            }
            if c & 0x02 != 0 {
                yv0 = w(ysb, 1);
                yv1 = w(ysb, 2);
                dye0 = dy0 - 1.0 - SQUISH3;
                dye1 = dy0 - 2.0 - s2;
            } else {
                yv0 = ysb;
                yv1 = ysb;
                dye0 = dy0 - SQUISH3;
                dye1 = dy0 - s2;
            }
            if c & 0x04 != 0 {
                zv0 = w(zsb, 1);
                zv1 = w(zsb, 2);
                dze0 = dz0 - 1.0 - SQUISH3;
                dze1 = dz0 - 2.0 - s2;
            } else {
                zv0 = zsb;
                zv1 = zsb;
                dze0 = dz0 - SQUISH3;
                dze1 = dz0 - s2;
            }
        } else {
            let c = if b_score < a_score { b_point } else { a_point };
            if c & 0x01 != 0 {
                xv0 = w(xsb, 2);
                xv1 = w(xsb, 1);
                dxe0 = dx0 - 2.0 - 1.0;
                dxe1 = dx0 - 1.0 - 1.0;
            } else {
                xv0 = xsb;
                xv1 = xsb;
                dxe0 = dx0 - 1.0;
                dxe1 = dxe0;
            }
            if c & 0x02 != 0 {
                yv0 = w(ysb, 1);
                yv1 = yv0;
                dye0 = dy0 - 1.0 - 1.0;
                dye1 = dye0;
                if c & 0x01 != 0 {
                    yv1 = w(yv1, 1);
                    dye1 -= 1.0;
                } else {
                    yv0 = w(yv0, 1);
                    dye0 -= 1.0;
                }
            } else {
                yv0 = ysb;
                yv1 = ysb;
                dye0 = dy0 - 1.0;
                dye1 = dye0;
            }
            if c & 0x04 != 0 {
                zv0 = w(zsb, 1);
                zv1 = w(zsb, 2);
                dze0 = dz0 - 1.0 - 1.0;
                dze1 = dz0 - 2.0 - 1.0;
            } else {
                zv0 = zsb;
                zv1 = zsb;
                dze0 = dz0 - 1.0;
                dze1 = dze0;
            }
        }
        let dx3 = dx0 - 1.0 - s2;
        let dy3 = dy0 - 1.0 - s2;
        let dz3 = dz0 - 0.0 - s2;
        add(&mut value, dx3, dy3, dz3, w(xsb, 1), w(ysb, 1), zsb);
        let dx2 = dx3;
        let dy2 = dy0 - 0.0 - s2;
        let dz2 = dz0 - 1.0 - s2;
        add(&mut value, dx2, dy2, dz2, w(xsb, 1), ysb, w(zsb, 1));
        let dx1 = dx0 - 0.0 - s2;
        let dy1 = dy3;
        let dz1 = dz2;
        add(&mut value, dx1, dy1, dz1, xsb, w(ysb, 1), w(zsb, 1));
        dx0 = dx0 - 1.0 - 1.0;
        dy0 = dy0 - 1.0 - 1.0;
        dz0 = dz0 - 1.0 - 1.0;
        add(&mut value, dx0, dy0, dz0, w(xsb, 1), w(ysb, 1), w(zsb, 1));
    } else {
        // Inside the octahedron between them.
        let p1 = xins + yins;
        let (mut a_point, a_score, mut a_further): (u8, f64, bool) = if p1 > 1.0 {
            (0x03, p1 - 1.0, true)
        } else {
            (0x04, 1.0 - p1, false)
        };
        let p2 = xins + zins;
        let (mut b_point, b_score, mut b_further): (u8, f64, bool) = if p2 > 1.0 {
            (0x05, p2 - 1.0, true)
        } else {
            (0x02, 1.0 - p2, false)
        };
        let p3 = yins + zins;
        if p3 > 1.0 {
            let score = p3 - 1.0;
            if a_score <= b_score && a_score < score {
                a_point = 0x06;
                a_further = true;
            } else if a_score > b_score && b_score < score {
                b_point = 0x06;
                b_further = true;
            }
        } else {
            let score = 1.0 - p3;
            if a_score <= b_score && a_score < score {
                a_point = 0x01;
                a_further = false;
            } else if a_score > b_score && b_score < score {
                b_point = 0x01;
                b_further = false;
            }
        }
        if a_further == b_further {
            if a_further {
                dxe0 = dx0 - 1.0 - 1.0;
                dye0 = dy0 - 1.0 - 1.0;
                dze0 = dz0 - 1.0 - 1.0;
                xv0 = w(xsb, 1);
                yv0 = w(ysb, 1);
                zv0 = w(zsb, 1);
                let c = a_point & b_point;
                if c & 0x01 != 0 {
                    dxe1 = dx0 - 2.0 - s2;
                    dye1 = dy0 - s2;
                    dze1 = dz0 - s2;
                    xv1 = w(xsb, 2);
                    yv1 = ysb;
                    zv1 = zsb;
                } else if c & 0x02 != 0 {
                    dxe1 = dx0 - s2;
                    dye1 = dy0 - 2.0 - s2;
                    dze1 = dz0 - s2;
                    xv1 = xsb;
                    yv1 = w(ysb, 2);
                    zv1 = zsb;
                } else {
                    dxe1 = dx0 - s2;
                    dye1 = dy0 - s2;
                    dze1 = dz0 - 2.0 - s2;
                    xv1 = xsb;
                    yv1 = ysb;
                    zv1 = w(zsb, 2);
                }
            } else {
                dxe0 = dx0;
                dye0 = dy0;
                dze0 = dz0;
                xv0 = xsb;
                yv0 = ysb;
                zv0 = zsb;
                let c = a_point | b_point;
                if c & 0x01 == 0 {
                    dxe1 = dx0 + 1.0 - SQUISH3;
                    dye1 = dy0 - 1.0 - SQUISH3;
                    dze1 = dz0 - 1.0 - SQUISH3;
                    xv1 = w(xsb, -1);
                    yv1 = w(ysb, 1);
                    zv1 = w(zsb, 1);
                } else if c & 0x02 == 0 {
                    dxe1 = dx0 - 1.0 - SQUISH3;
                    dye1 = dy0 + 1.0 - SQUISH3;
                    dze1 = dz0 - 1.0 - SQUISH3;
                    xv1 = w(xsb, 1);
                    yv1 = w(ysb, -1);
                    zv1 = w(zsb, 1);
                } else {
                    dxe1 = dx0 - 1.0 - SQUISH3;
                    dye1 = dy0 - 1.0 - SQUISH3;
                    dze1 = dz0 + 1.0 - SQUISH3;
                    xv1 = w(xsb, 1);
                    yv1 = w(ysb, 1);
                    zv1 = w(zsb, -1);
                }
            }
        } else {
            let (c1, c2) = if a_further {
                (a_point, b_point)
            } else {
                (b_point, a_point)
            };
            if c1 & 0x01 == 0 {
                dxe0 = dx0 + 1.0 - SQUISH3;
                dye0 = dy0 - 1.0 - SQUISH3;
                dze0 = dz0 - 1.0 - SQUISH3;
                xv0 = w(xsb, -1);
                yv0 = w(ysb, 1);
                zv0 = w(zsb, 1);
            } else if c1 & 0x02 == 0 {
                dxe0 = dx0 - 1.0 - SQUISH3;
                dye0 = dy0 + 1.0 - SQUISH3;
                dze0 = dz0 - 1.0 - SQUISH3;
                xv0 = w(xsb, 1);
                yv0 = w(ysb, -1);
                zv0 = w(zsb, 1);
            } else {
                dxe0 = dx0 - 1.0 - SQUISH3;
                dye0 = dy0 - 1.0 - SQUISH3;
                dze0 = dz0 + 1.0 - SQUISH3;
                xv0 = w(xsb, 1);
                yv0 = w(ysb, 1);
                zv0 = w(zsb, -1);
            }
            dxe1 = dx0 - s2;
            dye1 = dy0 - s2;
            dze1 = dz0 - s2;
            xv1 = xsb;
            yv1 = ysb;
            zv1 = zsb;
            if c2 & 0x01 != 0 {
                dxe1 -= 2.0;
                xv1 = w(xv1, 2);
            } else if c2 & 0x02 != 0 {
                dye1 -= 2.0;
                yv1 = w(yv1, 2);
            } else {
                dze1 -= 2.0;
                zv1 = w(zv1, 2);
            }
        }
        let dx1 = dx0 - 1.0 - SQUISH3;
        let dy1 = dy0 - 0.0 - SQUISH3;
        let dz1 = dz0 - 0.0 - SQUISH3;
        add(&mut value, dx1, dy1, dz1, w(xsb, 1), ysb, zsb);
        let dx2 = dx0 - 0.0 - SQUISH3;
        let dy2 = dy0 - 1.0 - SQUISH3;
        let dz2 = dz1;
        add(&mut value, dx2, dy2, dz2, xsb, w(ysb, 1), zsb);
        let dx3 = dx2;
        let dy3 = dy1;
        let dz3 = dz0 - 1.0 - SQUISH3;
        add(&mut value, dx3, dy3, dz3, xsb, ysb, w(zsb, 1));
        let dx4 = dx0 - 1.0 - s2;
        let dy4 = dy0 - 1.0 - s2;
        let dz4 = dz0 - 0.0 - s2;
        add(&mut value, dx4, dy4, dz4, w(xsb, 1), w(ysb, 1), zsb);
        let dx5 = dx4;
        let dy5 = dy0 - 0.0 - s2;
        let dz5 = dz0 - 1.0 - s2;
        add(&mut value, dx5, dy5, dz5, w(xsb, 1), ysb, w(zsb, 1));
        let dx6 = dx0 - 0.0 - s2;
        let dy6 = dy4;
        let dz6 = dz5;
        add(&mut value, dx6, dy6, dz6, xsb, w(ysb, 1), w(zsb, 1));
    }
    add(&mut value, dxe0, dye0, dze0, xv0, yv0, zv0);
    add(&mut value, dxe1, dye1, dze1, xv1, yv1, zv1);
    value / 103.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values the official server's noise functions gave for these inputs
    /// (as bits); 1200 such inputs were compared, all equal.
    #[test]
    fn matches_the_official_functions() {
        let bits = |v: f64| v.to_bits();
        assert_eq!(
            bits(simplex2(
                -1499591369,
                3018.6894607970753,
                -2686.221661748289
            )),
            0xbfb5defd3b035964
        );
        assert_eq!(
            bits(simplex2(1539610315, -70.0, -3830.363517961313)),
            0xbfc6b397039f9b2f
        );
        assert_eq!(
            bits(open2(-513308461, 1.258194850097933, -3515.957867819834)),
            0xbf8fa58838ad2f1a
        );
        assert_eq!(
            bits(open2(-977751426, -0.15159616482178295, -0.5815382700371163)),
            0xbfe6765725dc5ba5
        );
        assert_eq!(
            bits(simplex3(859713287, 72.0, -32.0, -634.8659068662382)),
            0xbfe158f48fa18dfa
        );
        assert_eq!(
            bits(simplex3(
                2053246341,
                -99.0,
                -2.330449471369354,
                1.7362307350906754
            )),
            0xbfd7d3801c14619c
        );
        assert_eq!(
            bits(open3(
                -276666575,
                60.0,
                -1.0771668295640546,
                -3123.0021849706472
            )),
            0x3fb609bb9813c5c3
        );
        assert_eq!(
            bits(open3(
                227826257,
                -2134.2184088910935,
                -1.179247877800902,
                4882.7046114361565
            )),
            0xbf9e97c27888186b
        );
        assert_eq!(
            bits(open3(
                -1627803988,
                -8208.27015281884,
                -0.8986304876464137,
                7476.486905650789
            )),
            0x3fe4d3117a957780
        );
    }
}
