//! What the crosshair points at: a ray from the eyes through the block
//! grid, cell by cell (a 3D DDA), to the first block that is not air.

/// The block a ray stopped at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    /// The block's cell.
    pub cell: [i32; 3],
    /// The side of the cell the ray came in through, as the step back out
    /// of it (`[0, 1, 0]`: from above). A placed block goes at `cell + normal`.
    pub normal: [i32; 3],
    /// How far along the ray, in blocks.
    pub distance: f64,
}

impl Hit {
    /// The cell next to the hit one, on the side the ray came from.
    pub fn before(&self) -> [i32; 3] {
        [
            self.cell[0] + self.normal[0],
            self.cell[1] + self.normal[1],
            self.cell[2] + self.normal[2],
        ]
    }
}

/// Walks the cells a ray from `from` along `dir` crosses, up to `reach`
/// blocks, and returns the first one `stops` says yes to. The cell the ray
/// starts in is never a hit (the eyes are inside it).
#[cfg(test)]
pub fn cast(
    from: [f64; 3],
    dir: [f64; 3],
    reach: f64,
    mut stops: impl FnMut(i32, i32, i32) -> bool,
) -> Option<Hit> {
    walk(from, dir, reach, |cell, t, normal, _| {
        stops(cell[0], cell[1], cell[2]).then_some((t, normal))
    })
}

/// The same, but a cell stops the ray only where the ray meets one of its
/// boxes (`boxes`: world coordinates, min x, y, z, max x, y, z; none: the
/// cell is passed through), and up to `reach` along the ray.
pub fn cast_boxes(
    from: [f64; 3],
    dir: [f64; 3],
    reach: f64,
    mut boxes: impl FnMut(i32, i32, i32) -> Option<Vec<[f32; 6]>>,
) -> Option<Hit> {
    walk(from, dir, reach, |cell, _, _, d| {
        let list = boxes(cell[0], cell[1], cell[2])?;
        let mut best: Option<(f64, [i32; 3])> = None;
        for b in list {
            if let Some((t0, normal)) = ray_box(from, d, b, reach)
                && best.is_none_or(|(t, _)| t0 < t)
            {
                best = Some((t0, normal));
            }
        }
        best
    })
}

/// Where a ray from `from` along the unit `d` enters the box `b` (min x,
/// y, z, max x, y, z) within `reach`: how far, and the side it came in
/// through (a ray starting inside enters at 0).
pub fn ray_box(from: [f64; 3], d: [f64; 3], b: [f32; 6], reach: f64) -> Option<(f64, [i32; 3])> {
    // Slabs: where the ray is inside the box on every axis.
    let (mut t0, mut t1, mut axis) = (0.0f64, f64::INFINITY, 0usize);
    for k in 0..3 {
        let (lo, hi) = (b[k] as f64, b[k + 3] as f64);
        if d[k].abs() < 1e-12 {
            if from[k] < lo || from[k] > hi {
                return None;
            }
            continue;
        }
        let (mut a, mut z) = ((lo - from[k]) / d[k], (hi - from[k]) / d[k]);
        if a > z {
            std::mem::swap(&mut a, &mut z);
        }
        if a > t0 {
            t0 = a;
            axis = k;
        }
        t1 = t1.min(z);
    }
    if t0 > t1 || t0 > reach {
        return None;
    }
    let mut normal = [0; 3];
    normal[axis] = if d[axis] > 0.0 { -1 } else { 1 };
    Some((t0, normal))
}

/// The cells a ray crosses, in order, up to `reach`; `hit` gets each cell,
/// where the ray enters it, through which side, and the ray's direction
/// (unit), and says whether (and where, through which side) it stops.
fn walk(
    from: [f64; 3],
    dir: [f64; 3],
    reach: f64,
    mut hit: impl FnMut([i32; 3], f64, [i32; 3], [f64; 3]) -> Option<(f64, [i32; 3])>,
) -> Option<Hit> {
    let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
    if len < 1e-12 || !len.is_finite() {
        return None;
    }
    let d = dir.map(|v| v / len);
    let mut cell = from.map(|v| v.floor() as i32);
    let mut step = [0i32; 3];
    // How far along the ray the next boundary of each axis is, and how far
    // apart those boundaries are.
    let mut next = [f64::INFINITY; 3];
    let mut delta = [f64::INFINITY; 3];
    for i in 0..3 {
        if d[i] > 0.0 {
            step[i] = 1;
            delta[i] = 1.0 / d[i];
            next[i] = (cell[i] as f64 + 1.0 - from[i]) / d[i];
        } else if d[i] < 0.0 {
            step[i] = -1;
            delta[i] = -1.0 / d[i];
            next[i] = (from[i] - cell[i] as f64) / -d[i];
        }
    }
    loop {
        // The axis whose boundary comes first.
        let a = if next[0] <= next[1] && next[0] <= next[2] {
            0
        } else if next[1] <= next[2] {
            1
        } else {
            2
        };
        let t = next[a];
        if t > reach {
            return None;
        }
        cell[a] += step[a];
        next[a] += delta[a];
        let mut normal = [0; 3];
        normal[a] = -step[a];
        if let Some((distance, normal)) = hit(cell, t, normal, d)
            && distance <= reach
        {
            return Some(Hit {
                cell,
                normal,
                distance,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looking_down_hits_the_floor_from_above() {
        // A floor at y = 10 (the cells of y 10 are blocks).
        let h = cast([0.5, 12.6, 0.5], [0.0, -1.0, 0.0], 5.0, |_, y, _| y <= 10).unwrap();
        assert_eq!(h.cell, [0, 10, 0]);
        assert_eq!(h.normal, [0, 1, 0]);
        assert_eq!(h.before(), [0, 11, 0]);
        assert!((h.distance - 1.6).abs() < 1e-9);
    }

    #[test]
    fn a_wall_is_hit_on_the_side_facing_the_eyes() {
        let wall = |x: i32, _: i32, _: i32| x == 3;
        let h = cast([0.5, 0.5, 0.5], [1.0, 0.2, 0.1], 10.0, wall).unwrap();
        assert_eq!(h.cell[0], 3);
        assert_eq!(h.normal, [-1, 0, 0]);
        let h = cast([5.5, 0.5, 0.5], [-1.0, 0.0, 0.0], 10.0, wall).unwrap();
        assert_eq!((h.cell, h.normal), ([3, 0, 0], [1, 0, 0]));
        // Negative coordinates round down.
        let h = cast([-0.5, 0.5, -2.5], [0.0, 0.0, 1.0], 10.0, |_, _, z| z == 1).unwrap();
        assert_eq!((h.cell, h.normal), ([-1, 0, 1], [0, 0, -1]));
    }

    #[test]
    fn nothing_in_reach_is_no_hit() {
        assert_eq!(
            cast([0.5, 0.5, 0.5], [1.0, 0.0, 0.0], 2.0, |x, _, _| x == 4),
            None
        );
        assert_eq!(
            cast([0.5, 0.5, 0.5], [0.0, 0.0, 0.0], 9.0, |_, _, _| true),
            None
        );
        // The starting cell does not count.
        let h = cast([0.5, 0.5, 0.5], [0.0, 1.0, 0.0], 3.0, |_, _, _| true).unwrap();
        assert_eq!(h.cell, [0, 1, 0]);
    }

    #[test]
    fn a_diagonal_ray_steps_through_every_cell_it_crosses() {
        let mut seen = Vec::new();
        cast([0.5, 0.5, 0.5], [1.0, 1.0, 0.0], 2.0, |x, y, z| {
            seen.push([x, y, z]);
            false
        });
        // Exactly through the corner: one axis then the other, no skipping.
        for w in seen.windows(2) {
            let d: i32 = (0..3).map(|i| (w[1][i] - w[0][i]).abs()).sum();
            assert_eq!(d, 1, "{seen:?}");
        }
    }
}
