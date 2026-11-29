//! Which entities a player is told about (spec 33).
//!
//! A player is sent only the entities near it: players, dropped items,
//! falling blocks and items flying to a player. Once per tick the server
//! works out, for each player, the set of entities in view; an entity that
//! entered the set is sent in full, one that left it is removed, and the
//! rest keep getting their ordinary updates. The pure rules are here; the
//! world supplies the entities.

use std::collections::BTreeSet;

/// Blocks in a chunk: view radii are asked and kept in chunks.
pub const CHUNK: i32 = 32;

/// The radius, in chunks, used until the client says otherwise.
pub const DEFAULT_CLIENT_CHUNKS: i32 = 6;

/// The server's own limit when none is configured.
pub const DEFAULT_MAX_CHUNKS: i32 = 32;

/// How much smaller than its squared distance an entity's thickness may be
/// before it is too small to be worth sending (`/entity lod`).
pub const LOD_RATIO: f64 = 3.5e-5;

/// Thickness (largest side of the hitbox) of the entities whose hitbox the
/// world does not know: dropped items and items in flight, falling blocks.
pub const ITEM_THICKNESS: f64 = 0.5;
pub const BLOCK_THICKNESS: f64 = 1.0;

/// A client's radius in chunks from the blocks it asked for (rounded up).
pub fn chunks_from_blocks(blocks: i32) -> i32 {
    (blocks as f32 / CHUNK as f32).ceil() as i32
}

/// The radius in chunks that applies: what the client asked for, between
/// zero and the server's limit.
pub fn effective_chunks(client: i32, max: i32) -> i32 {
    client.max(0).min(max.max(0))
}

/// One entity as the tracker sees it.
#[derive(Clone, Copy, Debug)]
pub struct Subject {
    pub id: i32,
    /// Where it was when the tracker last looked (see `Snapshot`).
    pub at: [f64; 3],
    /// The largest side of its hitbox.
    pub thickness: f64,
}

fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
}

/// Whether a viewer at `from` with a view of `radius` blocks is sent an
/// entity: it lies strictly inside the sphere, and it is not so small for
/// its distance that it is left out (a hitbox thinner than `lod` times the
/// squared distance).
pub fn in_view(from: [f64; 3], radius: f64, lod: f64, s: &Subject) -> bool {
    let d2 = dist2(from, s.at);
    d2 < radius * radius && s.thickness >= lod * d2
}

/// The entities of `subjects` that a viewer is sent.
pub fn visible(from: [f64; 3], radius: f64, lod: f64, subjects: &[Subject]) -> BTreeSet<i32> {
    subjects
        .iter()
        .filter(|s| in_view(from, radius, lod, s))
        .map(|s| s.id)
        .collect()
}

/// What changes for a viewer that knew `known` and now has `now` in view:
/// the ids to remove and the ids to send in full, both in id order.
pub fn changes(known: &BTreeSet<i32>, now: &BTreeSet<i32>) -> (Vec<i32>, Vec<i32>) {
    (
        known.difference(now).copied().collect(),
        now.difference(known).copied().collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(id: i32, x: f64, thickness: f64) -> Subject {
        Subject {
            id,
            at: [x, 0.0, 0.0],
            thickness,
        }
    }

    #[test]
    fn client_radius_rounds_up_and_is_limited() {
        assert_eq!(chunks_from_blocks(224), 7);
        assert_eq!(chunks_from_blocks(225), 8);
        assert_eq!(chunks_from_blocks(0), 0);
        assert_eq!(chunks_from_blocks(-40), -1);
        assert_eq!(effective_chunks(7, 32), 7);
        assert_eq!(effective_chunks(40, 32), 32);
        assert_eq!(effective_chunks(-3, 32), 0);
        assert_eq!(effective_chunks(7, 4), 4);
    }

    #[test]
    fn the_edge_of_the_sphere_is_outside() {
        let s = |x| at(1, x, 1.8);
        assert!(in_view([0.0; 3], 224.0, LOD_RATIO, &s(223.9)));
        assert!(!in_view([0.0; 3], 224.0, LOD_RATIO, &s(224.0)));
        assert!(!in_view([0.0; 3], 224.0, LOD_RATIO, &s(224.1)));
        // Distance counts in all three directions.
        let up = Subject {
            id: 1,
            at: [100.0, 150.0, 150.0],
            thickness: 1.8,
        };
        assert!(!in_view([0.0; 3], 224.0, LOD_RATIO, &up));
    }

    #[test]
    fn small_entities_drop_out_sooner() {
        let item = |x| at(2, x, ITEM_THICKNESS);
        assert!(in_view([0.0; 3], 1024.0, LOD_RATIO, &item(119.0)));
        assert!(!in_view([0.0; 3], 1024.0, LOD_RATIO, &item(120.0)));
        let player = |x| at(3, x, 1.8);
        assert!(in_view([0.0; 3], 1024.0, LOD_RATIO, &player(226.0)));
        assert!(!in_view([0.0; 3], 1024.0, LOD_RATIO, &player(227.0)));
        // A different ratio moves the line.
        assert!(in_view([0.0; 3], 1024.0, 0.0, &player(900.0)));
    }

    #[test]
    fn radius_zero_sees_nothing_not_even_itself() {
        let me = at(1, 0.0, 1.8);
        assert!(visible([0.0; 3], 0.0, LOD_RATIO, &[me]).is_empty());
    }

    #[test]
    fn changes_lists_leavers_and_arrivals() {
        let known: BTreeSet<i32> = [1, 2, 3].into();
        let now: BTreeSet<i32> = [2, 3, 4, 5].into();
        assert_eq!(changes(&known, &now), (vec![1], vec![4, 5]));
        assert_eq!(changes(&now, &now), (vec![], vec![]));
    }
}
