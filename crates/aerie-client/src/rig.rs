//! Models that move (creatures, players, items): a `.blockymodel` kept as
//! its tree of nodes, each node's faces in its own frame, and the
//! `.blockyanim` animations that turn, move, stretch and hide nodes over
//! time.
//!
//! As read here: a node sits at its parent's position plus the parent's
//! shape offset, in the parent's frame; an animation adds its position
//! delta (model units) to the node's position, turns the node by its
//! orientation delta after the node's own turn, and scales the node's
//! shape by its stretch delta about the shape's centre. Times are frames,
//! 60 a second; "smooth" keys ease in and out, others are linear.

use std::collections::HashMap;

use anyhow::{Context, Result};
use glam::{Mat4, Quat, Vec3};
use serde_json::Value;

use crate::model::{Quad, UNIT, node_faces, num, vec3};

/// Frames of an animation per second.
pub const FPS: f32 = 60.0;

#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub parent: Option<usize>,
    /// Position in the parent's frame (after the parent's shape offset),
    /// model units.
    pub pos: Vec3,
    pub rot: Quat,
    /// The shape's centre, model units, in the node's frame.
    pub offset: Vec3,
    /// The node's faces in its own frame, in blocks.
    pub quads: Vec<Quad>,
}

#[derive(Clone, Debug, Default)]
pub struct Rig {
    /// Parents before children.
    pub nodes: Vec<Node>,
    pub by_name: HashMap<String, usize>,
}

impl Rig {
    pub fn parse(bytes: &[u8]) -> Result<Rig> {
        let v: Value = serde_json::from_slice(bytes).context("model JSON")?;
        let roots = v
            .get("nodes")
            .and_then(Value::as_array)
            .context("model has no nodes")?;
        let mut rig = Rig::default();
        for n in roots {
            rig.add(n, None, Vec3::ZERO, 0);
        }
        Ok(rig)
    }

    fn add(&mut self, n: &Value, parent: Option<usize>, parent_offset: Vec3, depth: usize) {
        if depth > 64 {
            return;
        }
        let o = n.get("orientation");
        let rot = o.map_or(Quat::IDENTITY, |o| {
            Quat::from_xyzw(
                num(o, "x"),
                num(o, "y"),
                num(o, "z"),
                o.get("w").and_then(Value::as_f64).unwrap_or(1.0) as f32,
            )
            .normalize()
        });
        let offset = vec3(n.get("shape").and_then(|s| s.get("offset")), 0.0);
        let mut quads = Vec::new();
        node_faces(n, Vec3::ZERO, Quat::IDENTITY, &mut quads);
        let name = n
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let i = self.nodes.len();
        self.by_name.entry(name.clone()).or_insert(i);
        self.nodes.push(Node {
            name,
            parent,
            pos: parent_offset + vec3(n.get("position"), 0.0),
            rot,
            offset,
            quads,
        });
        if let Some(children) = n.get("children").and_then(Value::as_array) {
            for c in children {
                self.add(c, Some(i), offset, depth + 1);
            }
        }
    }
}

/// One node's keys.
#[derive(Clone, Debug, Default)]
pub struct Track {
    pub pos: Vec<(f32, Vec3, bool)>,
    pub rot: Vec<(f32, Quat, bool)>,
    pub stretch: Vec<(f32, Vec3, bool)>,
    pub visible: Vec<(f32, bool)>,
}

#[derive(Clone, Debug, Default)]
pub struct Anim {
    /// Frames.
    pub duration: f32,
    pub hold_last: bool,
    pub tracks: HashMap<String, Track>,
}

fn keys<T>(v: Option<&Value>, read: impl Fn(&Value) -> T) -> Vec<(f32, T, bool)> {
    let mut out: Vec<(f32, T, bool)> = v
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|k| {
            let t = k.get("time")?.as_f64()? as f32;
            let smooth = k.get("interpolationType").and_then(Value::as_str) == Some("smooth");
            Some((t, read(k.get("delta")?), smooth))
        })
        .collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

impl Anim {
    pub fn parse(bytes: &[u8]) -> Result<Anim> {
        let v: Value = serde_json::from_slice(bytes).context("animation JSON")?;
        let mut a = Anim {
            duration: v.get("duration").and_then(Value::as_f64).unwrap_or(0.0) as f32,
            hold_last: v
                .get("holdLastKeyframe")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            tracks: HashMap::new(),
        };
        for (name, t) in v
            .get("nodeAnimations")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let quat = |d: &Value| {
                Quat::from_xyzw(
                    num(d, "x"),
                    num(d, "y"),
                    num(d, "z"),
                    d.get("w").and_then(Value::as_f64).unwrap_or(1.0) as f32,
                )
                .normalize()
            };
            let track = Track {
                pos: keys(t.get("position"), |d| vec3(Some(d), 0.0)),
                rot: keys(t.get("orientation"), quat),
                stretch: keys(t.get("shapeStretch"), |d| vec3(Some(d), 1.0)),
                visible: keys(t.get("shapeVisible"), |d| d.as_bool().unwrap_or(true))
                    .into_iter()
                    .map(|(t, v, _)| (t, v))
                    .collect(),
            };
            a.tracks.insert(name.clone(), track);
        }
        Ok(a)
    }

    /// The time of its last key (frames): where a played-once animation
    /// rests.
    pub fn last_key(&self) -> f32 {
        self.tracks
            .values()
            .flat_map(|t| {
                t.pos
                    .iter()
                    .map(|k| k.0)
                    .chain(t.rot.iter().map(|k| k.0))
                    .chain(t.stretch.iter().map(|k| k.0))
                    .chain(t.visible.iter().map(|k| k.0))
            })
            .fold(0.0, f32::max)
    }

    /// The time (frames) `secs` into the animation, looping or held.
    pub fn frame(&self, secs: f32, looping: bool) -> f32 {
        let f = secs * FPS;
        // Held on its last key: played once.
        let looping = looping && !self.hold_last;
        if self.duration <= 0.0 {
            0.0
        } else if looping {
            f.rem_euclid(self.duration)
        } else {
            f.min(self.duration)
        }
    }
}

/// The value of keys at frame `t` (animations of `duration` frames that
/// loop go from the last key back to the first).
fn sample<T: Copy>(
    k: &[(f32, T, bool)],
    t: f32,
    duration: f32,
    mix: impl Fn(T, T, f32) -> T,
) -> Option<T> {
    let first = k.first()?;
    if k.len() == 1 || t <= first.0 && duration <= 0.0 {
        return Some(first.1);
    }
    let i = k.iter().position(|x| x.0 > t);
    let (a, b, span, into) = match i {
        Some(0) => {
            // Before the first key: from the last one, wrapped.
            let last = k.last()?;
            let span = first.0 + duration - last.0;
            (last, first, span, t + duration - last.0)
        }
        Some(i) => (&k[i - 1], &k[i], k[i].0 - k[i - 1].0, t - k[i - 1].0),
        None => {
            let last = k.last()?;
            let span = first.0 + duration - last.0;
            if span <= 0.0 {
                return Some(last.1);
            }
            (last, first, span, t - last.0)
        }
    };
    if span <= 0.0 {
        return Some(b.1);
    }
    let mut f = (into / span).clamp(0.0, 1.0);
    if a.2 {
        f = f * f * (3.0 - 2.0 * f);
    }
    Some(mix(a.1, b.1, f))
}

/// Where each node is and how its shape looks at a moment.
#[derive(Clone, Debug)]
pub struct Pose {
    /// Node frame to model space (blocks), per node.
    pub world: Vec<Mat4>,
    pub stretch: Vec<Vec3>,
    pub visible: Vec<bool>,
}

/// The pose of `rig` for `anims` (animation, frame, weight; weights add
/// up to one or less: what is left keeps the rest pose).
pub fn pose(rig: &Rig, anims: &[(&Anim, f32, f32)]) -> Pose {
    let n = rig.nodes.len();
    let mut p = Pose {
        world: Vec::with_capacity(n),
        stretch: vec![Vec3::ONE; n],
        visible: vec![true; n],
    };
    for (i, node) in rig.nodes.iter().enumerate() {
        let mut pos = node.pos;
        let mut rot = node.rot;
        for (a, t, w) in anims {
            let Some(tr) = a.tracks.get(&node.name) else {
                continue;
            };
            // Played once and held: past its last key a track stays there.
            let d = if a.hold_last { 0.0 } else { a.duration };
            if let Some(v) = sample(&tr.pos, *t, d, |a, b, f| a.lerp(b, f)) {
                pos += v * *w;
            }
            if let Some(q) = sample(&tr.rot, *t, d, |a, b, f| a.slerp(b, f)) {
                rot = rot * Quat::IDENTITY.slerp(q, *w);
            }
            if let Some(s) = sample(&tr.stretch, *t, d, |a, b, f| a.lerp(b, f)) {
                p.stretch[i] *= Vec3::ONE.lerp(s, *w);
            }
            if *w >= 0.5
                && let Some(last) = tr.visible.iter().rev().find(|k| k.0 <= *t)
            {
                p.visible[i] = last.1;
            }
        }
        let local = Mat4::from_rotation_translation(rot, pos / UNIT);
        let world = match node.parent {
            Some(pi) => p.world[pi] * local,
            None => local,
        };
        p.world.push(world);
    }
    p
}

/// The faces of `rig` in `pose`, in model space (blocks): each with the
/// node's world matrix applied and its shape stretched.
pub fn faces<'a>(rig: &'a Rig, pose: &'a Pose) -> impl Iterator<Item = ([Vec3; 4], &'a Quad)> + 'a {
    rig.nodes.iter().enumerate().flat_map(move |(i, node)| {
        let m = pose.world[i];
        let s = pose.stretch[i];
        let c = node.offset / UNIT;
        let show = pose.visible[i];
        node.quads.iter().filter(move |_| show).map(move |q| {
            let pos = q.pos.map(|p| m.transform_point3(c + (p - c) * s));
            (pos, q)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARM: &str = r#"{"nodes": [{"id": "0", "name": "Body",
        "position": {"x": 0, "y": 32, "z": 0},
        "orientation": {"x": 0, "y": 0, "z": 0, "w": 1},
        "shape": {"type": "box", "offset": {"x": 0, "y": 0, "z": 0},
            "stretch": {"x": 1, "y": 1, "z": 1},
            "settings": {"size": {"x": 8, "y": 8, "z": 8}},
            "visible": true,
            "textureLayout": {"front": {"offset": {"x": 0, "y": 0}}}},
        "children": [{"id": "1", "name": "Arm",
            "position": {"x": 16, "y": 0, "z": 0},
            "orientation": {"x": 0, "y": 0, "z": 0, "w": 1},
            "shape": {"type": "box", "offset": {"x": 0, "y": -8, "z": 0},
                "stretch": {"x": 1, "y": 1, "z": 1},
                "settings": {"size": {"x": 4, "y": 16, "z": 4}},
                "visible": true,
                "textureLayout": {"front": {"offset": {"x": 0, "y": 0}}}}}]}]}"#;

    const SWING: &str = r#"{"duration": 60, "holdLastKeyframe": false,
        "nodeAnimations": {"Arm": {
            "position": [{"time": 0, "delta": {"x": 0, "y": 0, "z": 0}, "interpolationType": "linear"},
                         {"time": 30, "delta": {"x": 0, "y": 32, "z": 0}, "interpolationType": "linear"}],
            "orientation": [], "shapeStretch": [], "shapeVisible": [{"time": 40, "delta": false}],
            "shapeUvOffset": []}}}"#;

    #[test]
    fn nodes_hang_from_their_parents() {
        let r = Rig::parse(ARM.as_bytes()).unwrap();
        assert_eq!(r.nodes.len(), 2);
        assert_eq!(r.nodes[1].parent, Some(0));
        let p = pose(&r, &[]);
        // The arm's frame is one block up and half a block to the side.
        let o = p.world[1].transform_point3(Vec3::ZERO);
        assert!((o - Vec3::new(0.5, 1.0, 0.0)).length() < 1e-5, "{o}");
    }

    #[test]
    fn animations_move_and_hide_nodes() {
        let r = Rig::parse(ARM.as_bytes()).unwrap();
        let a = Anim::parse(SWING.as_bytes()).unwrap();
        assert_eq!(a.duration, 60.0);
        // Half way to the second key: half a block up.
        let p = pose(&r, &[(&a, 15.0, 1.0)]);
        let o = p.world[1].transform_point3(Vec3::ZERO);
        assert!((o.y - 1.5).abs() < 1e-4, "{o}");
        assert!(p.visible[1]);
        let p = pose(&r, &[(&a, 45.0, 1.0)]);
        assert!(!p.visible[1]);
        // Looping: back toward the first key after the last.
        assert!((a.frame(1.25, true) - 15.0).abs() < 1e-3);
    }
}
