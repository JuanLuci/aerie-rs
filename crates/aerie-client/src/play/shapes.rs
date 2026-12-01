//! Block shapes as the server sends them (`UpdateBlockHitboxes`, and the
//! hitbox each block type names): boxes in the cell, turned with the
//! block's rotation. The crosshair's outline follows them.

use std::collections::HashMap;

use aerie_protocol::proto;

/// A box in the cell: min x, y, z, max x, y, z (0..1 for a plain block).
pub type Box3 = [f32; 6];

const UNIT: Box3 = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];

#[derive(Default)]
pub struct Shapes {
    boxes: HashMap<i32, Vec<Box3>>,
    /// The hitbox each block type uses (0: the plain unit box).
    hitbox: HashMap<u16, i32>,
}

impl Shapes {
    pub fn update_hitboxes(&mut self, m: &proto::UpdateBlockHitboxes) {
        if m.r#type == proto::UpdateType::INIT {
            self.boxes.clear();
        }
        for (i, hs) in m.block_base_hitboxes.iter().flatten() {
            self.boxes.insert(
                *i,
                hs.iter()
                    .map(|h| [h.min_x, h.min_y, h.min_z, h.max_x, h.max_y, h.max_z])
                    .collect(),
            );
        }
    }

    pub fn set_block_hitbox(&mut self, id: u16, hitbox: i32) {
        if hitbox > 0 {
            self.hitbox.insert(id, hitbox);
        } else {
            self.hitbox.remove(&id);
        }
    }

    /// The boxes of block `id` turned by rotation `rot`, in the cell.
    /// Whether a block of type `id` keeps to its own cell.
    pub fn one_cell(&self, id: u16) -> bool {
        self.boxes(id, 0)
            .iter()
            .all(|b| b[..3].iter().all(|v| *v >= -1e-3) && b[3..].iter().all(|v| *v <= 1.0 + 1e-3))
    }

    pub fn boxes(&self, id: u16, rot: u16) -> Vec<Box3> {
        let Some(list) = self.hitbox.get(&id).and_then(|h| self.boxes.get(h)) else {
            return vec![UNIT];
        };
        if list.is_empty() {
            return vec![UNIT];
        }
        let m = crate::mesh::rotation(rot);
        list.iter()
            .map(|b| {
                let mut out = [f32::MAX, f32::MAX, f32::MAX, f32::MIN, f32::MIN, f32::MIN];
                for corner in 0..8 {
                    let p = [
                        if corner & 1 == 0 { b[0] } else { b[3] } - 0.5,
                        if corner & 2 == 0 { b[1] } else { b[4] } - 0.5,
                        if corner & 4 == 0 { b[2] } else { b[5] } - 0.5,
                    ];
                    for a in 0..3 {
                        let v = m[a][0] as f32 * p[0]
                            + m[a][1] as f32 * p[1]
                            + m[a][2] as f32 * p[2]
                            + 0.5;
                        out[a] = out[a].min(v);
                        out[a + 3] = out[a + 3].max(v);
                    }
                }
                out
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slab_turns_with_its_block() {
        let mut s = Shapes::default();
        s.update_hitboxes(&proto::UpdateBlockHitboxes {
            r#type: proto::UpdateType::INIT,
            max_id: 2,
            block_base_hitboxes: Some(vec![(
                1,
                vec![proto::Hitbox {
                    min_x: 0.0,
                    min_y: 0.0,
                    min_z: 0.0,
                    max_x: 1.0,
                    max_y: 0.5,
                    max_z: 1.0,
                }],
            )]),
        });
        s.set_block_hitbox(7, 1);
        assert_eq!(s.boxes(7, 0), vec![[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]]);
        assert_eq!(s.boxes(3, 0), vec![UNIT]);
        // Half a turn of pitch (index 8) puts the slab at the top.
        let up = s.boxes(7, 8)[0];
        assert!(
            (up[1] - 0.5).abs() < 1e-6 && (up[4] - 1.0).abs() < 1e-6,
            "{up:?}"
        );
    }
}
